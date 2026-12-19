use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use image::GenericImageView;
use serde::Deserialize;

use crate::steam::{self, Game};

static IN_FLIGHT: LazyLock<Mutex<HashSet<u32>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static FAILED_AT: LazyLock<Mutex<HashMap<u32, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static KEY_WARNED: LazyLock<Mutex<bool>> = LazyLock::new(|| Mutex::new(false));

const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);
const MAX_DOWNLOAD: u64 = 8 * 1024 * 1024;
const MAX_TRIES: usize = 8;
/// Near-black pixels above this share of the cropped square mean a title on a black field.
const MAX_BLACK: f32 = 0.75;

#[derive(Debug, Deserialize)]
struct GridResponse {
	success: bool,
	#[serde(default)]
	data: Vec<Grid>,
}

#[derive(Debug, Clone, Deserialize)]
struct Grid {
	#[serde(default)]
	score: i64,
	#[serde(default)]
	upvotes: i64,
	url: String,
	#[serde(default)]
	mime: String,
}

pub fn is_downloading(appid: u32) -> bool {
	IN_FLIGHT.lock().unwrap_or_else(|err| err.into_inner()).contains(&appid)
}

/// Download a missing banner when the banner directory already exists.
pub fn ensure_banner(game: Game) {
	if !steam::banner_dir().is_dir() || steam::find_banner(&game.name).is_some() {
		return;
	}
	let Some(key) = api_key() else {
		let mut warned = KEY_WARNED.lock().unwrap_or_else(|err| err.into_inner());
		if !*warned {
			log::warn!("SteamGridDB key missing: put it in ~/.config/opendeck/steamgriddb.key");
			*warned = true;
		}
		return;
	};
	{
		let failed = FAILED_AT.lock().unwrap_or_else(|err| err.into_inner());
		if failed.get(&game.appid).is_some_and(|at| at.elapsed() < RETRY_AFTER) {
			return;
		}
	}
	{
		let mut flight = IN_FLIGHT.lock().unwrap_or_else(|err| err.into_inner());
		if !flight.insert(game.appid) {
			return;
		}
	}
	tokio::spawn(async move {
		let appid = game.appid;
		if let Err(err) = fetch_and_save(&game, &key).await {
			log::warn!("SteamGridDB {appid}: {err}");
			FAILED_AT.lock().unwrap_or_else(|err| err.into_inner()).insert(appid, Instant::now());
		}
		IN_FLIGHT.lock().unwrap_or_else(|err| err.into_inner()).remove(&appid);
		crate::refresh_all().await;
	});
}

fn api_key() -> Option<String> {
	if let Ok(key) = std::env::var("STEAMGRIDDB_API_KEY") {
		let key = key.trim().to_owned();
		if !key.is_empty() {
			return Some(key);
		}
	}
	let home = std::env::var("HOME").ok()?;
	let path = std::path::PathBuf::from(home).join(".config/opendeck/steamgriddb.key");
	let key = std::fs::read_to_string(path).ok()?.trim().to_owned();
	if key.is_empty() { None } else { Some(key) }
}

async fn fetch_and_save(game: &Game, key: &str) -> Result<(), String> {
	if steam::find_banner(&game.name).is_some() {
		return Ok(());
	}
	let client = reqwest::Client::builder()
		.timeout(Duration::from_secs(20))
		.build()
		.map_err(|err| err.to_string())?;
	let url = format!(
		"https://www.steamgriddb.com/api/v2/grids/steam/{}?mimes=image/png&nsfw=false",
		game.appid
	);
	let response = client
		.get(url)
		.bearer_auth(key)
		.send()
		.await
		.map_err(|err| err.to_string())?;
	if !response.status().is_success() {
		return Err(format!("grid list HTTP {}", response.status()));
	}
	let payload: GridResponse = response.json().await.map_err(|err| err.to_string())?;
	if !payload.success {
		return Err("grid list rejected".to_owned());
	}
	let ranked = ranked_pngs(&payload.data);
	if ranked.is_empty() {
		return Err("no PNG grid".to_owned());
	}
	let mut fallback: Option<(f32, image::DynamicImage)> = None;
	let mut last_err = "no usable PNG grid".to_owned();
	for grid in ranked.into_iter().take(MAX_TRIES) {
		match download_square(&client, &grid).await {
			Ok(square) => {
				let black = black_ratio(&square);
				if black <= MAX_BLACK {
					return save_square(game, square);
				}
				log::info!("SteamGridDB {}: skip grid, {:.0}% black", game.appid, black * 100.0);
				if fallback.as_ref().is_none_or(|(best, _)| black < *best) {
					fallback = Some((black, square));
				}
			}
			Err(err) => last_err = err,
		}
	}
	if let Some((_, square)) = fallback {
		return save_square(game, square);
	}
	Err(last_err)
}

async fn download_square(client: &reqwest::Client, grid: &Grid) -> Result<image::DynamicImage, String> {
	if !grid.url.starts_with("https://") {
		return Err("grid URL is not HTTPS".to_owned());
	}
	let image = client.get(&grid.url).send().await.map_err(|err| err.to_string())?;
	if !image.status().is_success() {
		return Err(format!("grid download HTTP {}", image.status()));
	}
	if image.content_length().is_some_and(|len| len > MAX_DOWNLOAD) {
		return Err("grid is larger than 8 MiB".to_owned());
	}
	let bytes = image.bytes().await.map_err(|err| err.to_string())?;
	if bytes.len() as u64 > MAX_DOWNLOAD {
		return Err("grid is larger than 8 MiB".to_owned());
	}
	let decoded = image::load_from_memory(&bytes).map_err(|err| err.to_string())?;
	Ok(center_square(decoded))
}

fn save_square(game: &Game, square: image::DynamicImage) -> Result<(), String> {
	let path = steam::banner_dir().join(format!("{}.png", banner_stem(&game.name)));
	if path.exists() || steam::find_banner(&game.name).is_some() {
		return Ok(());
	}
	square.save(&path).map_err(|err| err.to_string())
}

fn is_png(grid: &Grid) -> bool {
	grid.mime.is_empty() || grid.mime == "image/png" || grid.url.to_ascii_lowercase().contains(".png")
}

/// Highest score first. The API often returns score 0 for every grid, already
/// ordered with the best first, so equal scores keep that order.
fn ranked_pngs(grids: &[Grid]) -> Vec<Grid> {
	let mut ranked: Vec<(usize, &Grid)> = grids.iter().enumerate().filter(|(_, grid)| is_png(grid)).collect();
	ranked.sort_by(|a, b| {
		b.1.score
			.cmp(&a.1.score)
			.then(b.1.upvotes.cmp(&a.1.upvotes))
			.then(a.0.cmp(&b.0))
	});
	ranked.into_iter().map(|(_, grid)| grid.clone()).collect()
}

fn black_ratio(image: &image::DynamicImage) -> f32 {
	let rgba = image.to_rgba8();
	let mut black = 0u32;
	let mut total = 0u32;
	for pixel in rgba.pixels() {
		total += 1;
		let [red, green, blue, alpha] = pixel.0;
		if alpha < 16 || (red < 18 && green < 18 && blue < 18) {
			black += 1;
		}
	}
	if total == 0 { 1.0 } else { black as f32 / total as f32 }
}

fn center_square(image: image::DynamicImage) -> image::DynamicImage {
	let (width, height) = image.dimensions();
	let side = width.min(height);
	let x = (width - side) / 2;
	let y = (height - side) / 2;
	image.crop_imm(x, y, side, side)
}

fn banner_stem(name: &str) -> String {
	let cleaned: String = name.chars().filter(|ch| !matches!(ch, '®' | '™' | '©')).collect();
	let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
	cleaned.replace(['/', '\\', '\0'], "-")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn prefers_the_highest_score_then_upvotes() {
		let grids = vec![
			Grid { score: 2, upvotes: 9, url: "https://cdn.example/a.png".into(), mime: "image/png".into() },
			Grid { score: 5, upvotes: 1, url: "https://cdn.example/b.png".into(), mime: "image/png".into() },
			Grid { score: 5, upvotes: 4, url: "https://cdn.example/c.png".into(), mime: "image/png".into() },
		];
		assert_eq!(ranked_pngs(&grids)[0].url, "https://cdn.example/c.png");
	}

	#[test]
	fn equal_scores_keep_the_api_order() {
		let grids = vec![
			Grid { score: 0, upvotes: 0, url: "https://cdn.example/first.png".into(), mime: "image/png".into() },
			Grid { score: 0, upvotes: 0, url: "https://cdn.example/last.png".into(), mime: "image/png".into() },
		];
		assert_eq!(ranked_pngs(&grids)[0].url, "https://cdn.example/first.png");
	}

	#[test]
	fn a_black_title_card_is_too_black() {
		let mut image = image::RgbaImage::from_pixel(40, 40, image::Rgba([0, 0, 0, 255]));
		for x in 10..30 {
			image.put_pixel(x, 20, image::Rgba([240, 240, 240, 255]));
		}
		assert!(black_ratio(&image::DynamicImage::ImageRgba8(image)) > MAX_BLACK);
	}

	#[test]
	fn a_dark_illustration_is_kept() {
		let image = image::RgbaImage::from_pixel(40, 40, image::Rgba([28, 24, 22, 255]));
		assert!(black_ratio(&image::DynamicImage::ImageRgba8(image)) <= MAX_BLACK);
	}

	#[test]
	fn center_crop_keeps_a_square() {
		let image = image::DynamicImage::new_rgb8(600, 900);
		let square = center_square(image);
		assert_eq!(square.dimensions(), (600, 600));
	}

	#[test]
	fn banner_stem_drops_the_trademark_sign() {
		assert_eq!(banner_stem("Darkest Dungeon® II"), "Darkest Dungeon II");
	}
}
