//! `cbh-ui --probe`: a headless integration check.
//!
//! It exercises exactly the D-Bus calls the window makes, without starting a GUI, so the client
//! layer can be verified over SSH or in CI on a machine with no display.

use serde_json::{json, Value};

use crate::ipc;
use crate::model;

pub fn run() -> Result<(), String> {
    futures_lite::future::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("no session bus: {err}"))?;
        let proxy = crate::dbus::DaemonProxy::new(&connection)
            .await
            .map_err(|err| format!("cannot create the proxy: {err}"))?;

        let ping = proxy
            .ping()
            .await
            .map_err(|err| format!("the service is not reachable: {err}"))?;
        let status = proxy.status().await.map_err(|err| err.to_string())?;
        let stats = proxy.stats().await.map_err(|err| err.to_string())?;
        let list = proxy.list(5).await.map_err(|err| err.to_string())?;
        let search = proxy.search("", 3).await.map_err(|err| err.to_string())?;
        let settings = proxy.get_settings().await.map_err(|err| err.to_string())?;
        let ui = proxy.get_ui_settings().await.map_err(|err| err.to_string())?;
        let shortcut = proxy.get_shortcut().await.ok();

        let now = cbh_core::ids::now_ms();
        let entries = ipc::parse_entries(&list);
        let search_hits = ipc::parse_entries(&search).len();
        let entry_lookup = match entries.first() {
            Some(first) => match proxy.get_entry(&first.id).await {
                Ok(json) => ipc::parse_entry(&json).is_some(),
                Err(_) => false,
            },
            None => false,
        };
        let recent: Vec<Value> = entries
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "preview": model::preview(&entry.text),
                    "meta": model::meta_line(entry, now),
                    "pinned": entry.pinned,
                    "rtl": model::is_rtl(&entry.text),
                })
            })
            .collect();

        let report = json!({
            "ok": true,
            "ping": ping,
            "status": parse_or_null(&status),
            "stats": parse_or_null(&stats),
            "recent": recent,
            "searchHits": search_hits,
            "entryLookup": entry_lookup,
            "settings": parse_or_null(&settings),
            "uiSettings": parse_or_null(&ui),
            "shortcut": shortcut.as_deref().and_then(ipc::parse_shortcut),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?
        );
        Ok(())
    })
}

fn parse_or_null(json_text: &str) -> Value {
    serde_json::from_str(json_text).unwrap_or(Value::Null)
}
