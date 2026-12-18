use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
	pub appid: u32,
	pub name: String,
	pub last_played: u64,
}

pub fn recent_games() -> Result<Vec<Game>, String> {
	let root = steam_root().ok_or_else(|| "Steam directory not found".to_owned())?;
	let config = newest_localconfig(&root).ok_or_else(|| "Steam localconfig.vdf not found".to_owned())?;
	let text = fs::read_to_string(&config).map_err(|err| err.to_string())?;
	let mut played = last_played(&text);
	let names = installed_names(&root);
	played.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
	Ok(played
		.into_iter()
		.map(|(appid, last_played)| Game {
			appid,
			name: names.get(&appid).cloned().unwrap_or_else(|| appid.to_string()),
			last_played,
		})
		.collect())
}

pub fn is_ignored(game: &Game, list: &str) -> bool {
	for line in list.lines() {
		let line = line.trim();
		if line.is_empty() {
			continue;
		}
		if line.chars().all(|c| c.is_ascii_digit()) && line == game.appid.to_string() {
			return true;
		}
		if comparable_name(&game.name) == comparable_name(line) {
			return true;
		}
	}
	false
}

pub fn banner_dir() -> PathBuf {
	let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
	PathBuf::from(home).join(".config/opendeck/steam-banners")
}

/// PNG or JPEG whose file name, without the extension, equals the game name.
pub fn find_banner(name: &str) -> Option<PathBuf> {
	find_banner_in(&banner_dir(), name)
}

fn comparable_name(value: &str) -> String {
	value
		.chars()
		.filter(|ch| !matches!(ch, '®' | '™' | '©'))
		.collect::<String>()
		.split_whitespace()
		.collect::<Vec<_>>()
		.join(" ")
		.to_lowercase()
}

fn find_banner_in(dir: &Path, name: &str) -> Option<PathBuf> {
	let wanted = comparable_name(name);
	let mut found: Option<(u8, PathBuf)> = None;
	for entry in fs::read_dir(dir).ok()?.flatten() {
		let path = entry.path();
		let ext = path.extension().and_then(|ext| ext.to_str())?.to_ascii_lowercase();
		let rank = match ext.as_str() {
			"png" => 0,
			"jpg" | "jpeg" => 1,
			_ => continue,
		};
		let stem = path.file_stem().and_then(|stem| stem.to_str())?;
		if comparable_name(stem) != wanted {
			continue;
		}
		if found.as_ref().is_none_or(|current| rank < current.0) {
			found = Some((rank, path));
		}
	}
	found.map(|(_, path)| path)
}

fn steam_root() -> Option<PathBuf> {
	let home = PathBuf::from(std::env::var("HOME").ok()?);
	[home.join(".local/share/Steam"), home.join(".steam/steam")]
		.into_iter()
		.find(|path| path.join("userdata").is_dir())
}

fn newest_localconfig(root: &Path) -> Option<PathBuf> {
	let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
	let userdata = root.join("userdata");
	let entries = fs::read_dir(&userdata).ok()?;
	for entry in entries.flatten() {
		let path = entry.path().join("config/localconfig.vdf");
		let modified = fs::metadata(&path).and_then(|meta| meta.modified()).ok();
		if let Some(modified) = modified {
			if best.as_ref().is_none_or(|current| modified > current.0) {
				best = Some((modified, path));
			}
		}
	}
	best.map(|(_, path)| path)
}

fn installed_names(root: &Path) -> HashMap<u32, String> {
	let mut names = HashMap::new();
	for library in library_paths(root) {
		let steamapps = library.join("steamapps");
		let Ok(entries) = fs::read_dir(&steamapps) else {
			continue;
		};
		for entry in entries.flatten() {
			let path = entry.path();
			let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
				continue;
			};
			if file_name.starts_with("appmanifest_") && file_name.ends_with(".acf") {
				if let Some((appid, name)) = read_manifest(&path) {
					names.insert(appid, name);
				}
			}
		}
	}
	names
}

fn library_paths(root: &Path) -> Vec<PathBuf> {
	let mut paths = vec![root.to_path_buf()];
	let folders = root.join("steamapps/libraryfolders.vdf");
	let Ok(text) = fs::read_to_string(&folders) else {
		return paths;
	};
	for pair in object_strings(&text) {
		if pair.0 == "path" {
			paths.push(PathBuf::from(pair.1));
		}
	}
	paths
}

fn read_manifest(path: &Path) -> Option<(u32, String)> {
	let text = fs::read_to_string(path).ok()?;
	let mut appid = None;
	let mut name = None;
	for (key, value) in object_strings(&text) {
		if key == "appid" {
			appid = value.parse().ok();
		} else if key == "name" {
			name = Some(value);
		}
	}
	Some((appid?, name?))
}

/// `"key" "value"` pairs that are not objects.
fn object_strings(text: &str) -> Vec<(String, String)> {
	let tokens = tokenize(text);
	let mut pairs = Vec::new();
	let mut index = 0;
	while index + 1 < tokens.len() {
		match (&tokens[index], &tokens[index + 1]) {
			(Token::String(key), Token::String(value)) => {
				pairs.push((key.clone(), value.clone()));
				index += 2;
			}
			_ => index += 1,
		}
	}
	pairs
}

fn last_played(text: &str) -> Vec<(u32, u64)> {
	let tokens = tokenize(text);
	let mut stack: Vec<String> = Vec::new();
	let mut pending: Option<String> = None;
	let mut played = Vec::new();
	for token in tokens {
		match token {
			Token::String(value) => match pending.take() {
				None => pending = Some(value),
				Some(key) => {
					let appid = stack.last().and_then(|app| app.parse::<u32>().ok());
					let timestamp = value.parse::<u64>().ok();
					if key == "LastPlayed" && stack.iter().any(|item| item == "apps") {
						if let (Some(appid), Some(timestamp)) = (appid, timestamp) {
							played.push((appid, timestamp));
						}
					}
				}
			},
			Token::Open => {
				if let Some(key) = pending.take() {
					stack.push(key);
				}
			}
			Token::Close => {
				stack.pop();
				pending = None;
			}
		}
	}
	played
}

enum Token {
	String(String),
	Open,
	Close,
}

fn tokenize(text: &str) -> Vec<Token> {
	let mut tokens = Vec::new();
	let chars: Vec<char> = text.chars().collect();
	let mut index = 0;
	while index < chars.len() {
		match chars[index] {
			'"' => {
				index += 1;
				let mut value = String::new();
				while index < chars.len() {
					match chars[index] {
						'\\' if index + 1 < chars.len() => {
							value.push(chars[index + 1]);
							index += 2;
						}
						'"' => {
							index += 1;
							break;
						}
						ch => {
							value.push(ch);
							index += 1;
						}
					}
				}
				tokens.push(Token::String(value));
			}
			'{' => {
				tokens.push(Token::Open);
				index += 1;
			}
			'}' => {
				tokens.push(Token::Close);
				index += 1;
			}
			_ => index += 1,
		}
	}
	tokens
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_last_played_inside_apps() {
		let text = r#"
			"apps"
			{
				"1422450"
				{
					"Playtime" "10"
					"LastPlayed" "50"
				}
				"760"
				{
					"cloud" { "used_files" "2" }
				}
			}
		"#;
		assert_eq!(last_played(text), vec![(1422450, 50)]);
	}

	#[test]
	fn ignore_matches_full_name_or_appid() {
		let game = Game {
			appid: 1422450,
			name: "Deadlock".to_owned(),
			last_played: 1,
		};
		let other = Game {
			appid: 381210,
			name: "Dead by Daylight".to_owned(),
			last_played: 1,
		};
		let sequel = Game {
			appid: 1940340,
			name: "Darkest Dungeon II".to_owned(),
			last_played: 1,
		};
		assert!(is_ignored(&game, "Deadlock\n"));
		assert!(is_ignored(&game, "deadlock"));
		assert!(!is_ignored(&other, "Deadlock\n"));
		assert!(!is_ignored(&sequel, "Darkest\nDarkest Dungeon"));
		assert!(is_ignored(&sequel, "Darkest Dungeon II"));
		assert!(is_ignored(
			&Game {
				appid: 1940340,
				name: "Darkest Dungeon® II".to_owned(),
				last_played: 1,
			},
			"Darkest Dungeon II",
		));
		assert!(is_ignored(&game, "1422450"));
	}

	#[test]
	fn banner_file_matches_the_full_game_name() {
		let dir = std::env::temp_dir().join(format!("steam-banners-test-{}", std::process::id()));
		fs::create_dir_all(&dir).unwrap();
		fs::write(dir.join("Darkest Dungeon.png"), b"png").unwrap();
		fs::write(dir.join("Darkest Dungeon II.jpg"), b"jpg").unwrap();
		let sequel = find_banner_in(&dir, "Darkest Dungeon® II").unwrap();
		assert_eq!(sequel.file_stem().and_then(|stem| stem.to_str()), Some("Darkest Dungeon II"));
		assert!(find_banner_in(&dir, "Darkest").is_none());
		let _ = fs::remove_dir_all(&dir);
	}
}
