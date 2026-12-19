mod art;
mod steam;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use openaction::global_events::{DidReceiveGlobalSettingsEvent, GlobalEventHandler, set_global_event_handler};
use openaction::{async_trait, get_instance, Action, Instance, OpenActionResult};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
	slot: u32,
}

struct Bound {
	slot: u32,
	appid: u32,
}

#[derive(Clone, PartialEq, Eq)]
struct Shown {
	title: String,
	image_key: Option<String>,
}

static BOUNDS: LazyLock<Mutex<HashMap<String, Bound>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static SHOWN: LazyLock<Mutex<HashMap<String, Shown>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static IGNORE: LazyLock<Mutex<String>> = LazyLock::new(|| Mutex::new(String::new()));

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(|err| err.into_inner())
}

struct Handler;

#[async_trait]
impl GlobalEventHandler for Handler {
	async fn plugin_ready(&self) -> OpenActionResult<()> {
		openaction::get_global_settings().await?;
		tokio::spawn(async {
			loop {
				refresh_all().await;
				tokio::time::sleep(Duration::from_secs(15)).await;
			}
		});
		Ok(())
	}

	async fn did_receive_global_settings(&self, event: DidReceiveGlobalSettingsEvent) -> OpenActionResult<()> {
		let ignore = event
			.payload
			.settings
			.get("ignore")
			.and_then(|value| value.as_str())
			.unwrap_or("")
			.to_owned();
		*lock(&IGNORE) = ignore;
		refresh_all().await;
		Ok(())
	}
}

static HANDLER: Handler = Handler;

struct RecentAction;

#[async_trait]
impl Action for RecentAction {
	const UUID: &'static str = "me.rb.steamrecent.recent";
	type Settings = Settings;

	async fn will_appear(&self, instance: &Instance, settings: &Self::Settings) -> OpenActionResult<()> {
		let slot = claim(&instance.instance_id, settings.slot);
		if slot != settings.slot {
			let mut updated = settings.clone();
			updated.slot = slot;
			instance.set_settings(&updated).await?;
		}
		// OpenDeck finishes creating the key after willAppear returns, and that reply
		// overwrites a title or image sent during the event. Paint again once the key exists.
		let id = instance.instance_id.clone();
		tokio::spawn(async move {
			tokio::time::sleep(Duration::from_millis(400)).await;
			lock(&SHOWN).remove(&id);
			refresh_all().await;
		});
		Ok(())
	}

	async fn will_disappear(&self, instance: &Instance, _settings: &Self::Settings) -> OpenActionResult<()> {
		lock(&BOUNDS).remove(&instance.instance_id);
		lock(&SHOWN).remove(&instance.instance_id);
		Ok(())
	}

	async fn did_receive_settings(&self, instance: &Instance, settings: &Self::Settings) -> OpenActionResult<()> {
		claim(&instance.instance_id, settings.slot);
		refresh_all().await;
		Ok(())
	}

	async fn property_inspector_did_appear(&self, instance: &Instance, settings: &Self::Settings) -> OpenActionResult<()> {
		send_inspector(instance, settings.slot).await
	}

	async fn send_to_plugin(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
		payload: &serde_json::Value,
	) -> OpenActionResult<()> {
		if let Some(ignore) = payload.get("ignore").and_then(|value| value.as_str()) {
			*lock(&IGNORE) = ignore.to_owned();
			openaction::set_global_settings(json!({ "ignore": ignore })).await?;
			refresh_all().await;
			return Ok(());
		}
		send_inspector(instance, settings.slot).await
	}

	async fn key_up(&self, instance: &Instance, _settings: &Self::Settings) -> OpenActionResult<()> {
		let appid = lock(&BOUNDS).get(&instance.instance_id).map(|bound| bound.appid).unwrap_or(0);
		if appid == 0 {
			instance.show_alert().await?;
			return Ok(());
		}
		match tokio::process::Command::new("xdg-open")
			.arg(format!("steam://rungameid/{appid}"))
			.spawn()
		{
			Ok(_) => Ok(()),
			Err(err) => {
				log::warn!("failed to launch {appid}: {err}");
				instance.show_alert().await?;
				Ok(())
			}
		}
	}
}

fn claim(id: &str, requested: u32) -> u32 {
	let mut bounds = lock(&BOUNDS);
	let slot = if requested == 0 {
		let mut slot = 1;
		while bounds.values().any(|bound| bound.slot == slot) {
			slot += 1;
		}
		slot
	} else {
		requested
	};
	let appid = bounds.get(id).map(|bound| bound.appid).unwrap_or(0);
	bounds.insert(id.to_owned(), Bound { slot, appid });
	slot
}

async fn send_inspector(instance: &Instance, slot: u32) -> OpenActionResult<()> {
	instance
		.send_to_property_inspector(json!({
			"ignore": lock(&IGNORE).clone(),
			"slot": slot,
		}))
		.await
}

pub(crate) async fn refresh_all() {
	let games = match steam::recent_games() {
		Ok(games) => games,
		Err(err) => {
			log::warn!("steam recent games: {err}");
			return;
		}
	};
	let ignore = lock(&IGNORE).clone();
	let games: Vec<_> = games.into_iter().filter(|game| !steam::is_ignored(game, &ignore)).collect();
	let slots: Vec<(String, u32)> = lock(&BOUNDS).iter().map(|(id, bound)| (id.clone(), bound.slot)).collect();
	for (id, slot) in slots {
		let Some(instance) = get_instance(id.clone()).await else {
			continue;
		};
		let game = slot.checked_sub(1).and_then(|index| games.get(index as usize));
		let appid = game.map(|game| game.appid).unwrap_or(0);
		if let Some(bound) = lock(&BOUNDS).get_mut(&id) {
			bound.appid = appid;
		}
		if let Some(game) = game {
			if steam::find_banner(&game.name).is_none() {
				art::ensure_banner(game.clone());
			}
		}
		let banner = game.and_then(|game| steam::find_banner(&game.name));
		let downloading = banner.is_none() && game.is_some_and(|game| art::is_downloading(game.appid));
		let image_key = if downloading {
			Some("download".to_owned())
		} else {
			banner.as_ref().and_then(|path| image_key(path))
		};
		let fallback_title = game.map(|game| clip(&game.name)).unwrap_or_else(|| "—".to_owned());
		let previous = lock(&SHOWN).get(&id).cloned();
		let title = if image_key.is_some() && !downloading {
			String::new()
		} else {
			fallback_title.clone()
		};
		if previous.as_ref().is_some_and(|shown| shown.title == title && shown.image_key == image_key) {
			continue;
		}
		let url = if downloading {
			Some(download_icon_url())
		} else {
			banner.as_ref().and_then(|path| data_url(path))
		};
		if let Some(url) = url {
			if let Err(err) = instance.set_image(Some(url), None::<u16>).await {
				log::warn!("set_image: {err}");
				continue;
			}
			if let Err(err) = instance.set_title(Some(title.clone()), None::<u16>).await {
				log::warn!("set_title: {err}");
				continue;
			}
		} else {
			if let Err(err) = instance.set_title(Some(title.clone()), None::<u16>).await {
				log::warn!("set_title: {err}");
				continue;
			}
			if previous.as_ref().is_some_and(|shown| shown.image_key.is_some()) {
				if let Err(err) = instance.set_image(None::<String>, None::<u16>).await {
					log::warn!("set_image: {err}");
					continue;
				}
			}
		}
		lock(&SHOWN).insert(id, Shown { title, image_key });
	}
}

fn image_key(path: &std::path::Path) -> Option<String> {
	let meta = std::fs::metadata(path).ok()?;
	let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
	Some(format!("{}:{modified}:{}", path.display(), meta.len()))
}

fn download_icon_url() -> String {
	static URL: LazyLock<String> = LazyLock::new(|| {
		let bytes = include_bytes!("../me.rb.steamrecent.sdPlugin/icons/download.png");
		format!(
			"data:image/png;base64,{}",
			base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
		)
	});
	URL.clone()
}

fn data_url(path: &std::path::Path) -> Option<String> {
	let meta = std::fs::metadata(path).ok()?;
	if meta.len() > 2 * 1024 * 1024 {
		log::warn!("banner is larger than 2 MiB: {}", path.display());
		return None;
	}
	let mime = match path.extension().and_then(|ext| ext.to_str()).map(|ext| ext.to_ascii_lowercase()).as_deref() {
		Some("png") => "image/png",
		Some("jpg") | Some("jpeg") => "image/jpeg",
		_ => return None,
	};
	let bytes = std::fs::read(path).ok()?;
	Some(format!("data:{mime};base64,{}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)))
}

fn clip(name: &str) -> String {
	name.chars().take(48).collect()
}

#[tokio::main]
async fn main() -> OpenActionResult<()> {
	env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
	set_global_event_handler(&HANDLER);
	openaction::register_action(RecentAction).await;
	openaction::run(std::env::args().collect()).await
}
