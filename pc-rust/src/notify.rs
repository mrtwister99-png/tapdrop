//! Oznámení Windows o přijatých souborech; kliknutí otevře složku a soubor označí.

use crate::state::{Received, Shared};
use std::sync::Arc;
use std::time::Duration;

/// Více souborů poslaných najednou se spojí do jednoho oznámení.
pub async fn watch(s: Arc<Shared>) {
    register();
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let batch = {
            let mut g = s.lock();
            let quiet = g.arrived_at.is_some_and(|t| t.elapsed() > Duration::from_millis(1200));
            if !quiet || g.progress.values().any(|p| p.upload) {
                continue;
            }
            g.arrived_at = None;
            std::mem::take(&mut g.arrived)
        };
        show(&batch);
    }
}

/// (nadpis, řádek 1, řádek 2)
fn texts(files: &[Received]) -> Option<(String, String, String)> {
    let last = files.last()?;
    let from = last.peer.as_deref().unwrap_or("telefonu");
    let same = files.iter().all(|f| f.peer == last.peer);
    let from = if same { format!(" z {from}") } else { String::new() };
    let title = match files.len() {
        1 => format!("Přišel soubor{from}"),
        n @ 2..=4 => format!("Přišly {n} soubory{from}"),
        n => format!("Přišlo {n} souborů{from}"),
    };
    let mut names = files.iter().take(3).map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
    if files.len() > 3 {
        names.push_str(" …");
    }
    let dir = last.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
    Some((title, names, format!("{dir} · klikni pro otevření")))
}

#[cfg(windows)]
const APP_ID: &str = "cz.tapdrop.pc";

/// Bez téhle registrace by Windows oznámení neinstalované aplikace nezobrazily pod jejím jménem.
#[cfg(windows)]
fn register() {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let r = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(format!("Software\\Classes\\AppUserModelId\\{APP_ID}"))
        .and_then(|(k, _)| k.set_value("DisplayName", &"TapDrop"));
    if let Err(e) = r {
        tracing::warn!("Registrace oznámení: {e}");
    }
}

#[cfg(windows)]
fn show(files: &[Received]) {
    use tauri_winrt_notification::{Duration as Len, Sound, Toast};
    let Some((title, names, dir)) = texts(files) else { return };
    let path = files[files.len() - 1].path.clone();
    let r = Toast::new(APP_ID)
        .title(&title)
        .text1(&names)
        .text2(&dir)
        .sound(Some(Sound::Default))
        .duration(Len::Long)
        .on_activated(move |_| {
            crate::sys::reveal(&path);
            Ok(())
        })
        .show();
    match r {
        Ok(()) => tracing::info!("Oznámení: {title}"),
        Err(e) => tracing::warn!("Oznámení se nezobrazilo: {e}"),
    }
}

#[cfg(not(windows))]
fn register() {}
#[cfg(not(windows))]
fn show(files: &[Received]) {
    let _ = texts(files);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str, peer: Option<&str>) -> Received {
        let path = std::path::PathBuf::from("C:\\TapDrop").join(name);
        Received { name: name.into(), path, size: 1, time: 0, peer: peer.map(String::from) }
    }

    #[test]
    fn notification_texts() {
        assert!(texts(&[]).is_none());
        let (t, n, d) = texts(&[f("a.txt", None)]).unwrap();
        assert_eq!((t.as_str(), n.as_str()), ("Přišel soubor z telefonu", "a.txt"));
        assert!(d.starts_with("C:\\TapDrop"));
        let many: Vec<_> = (0..5).map(|i| f(&i.to_string(), Some("NTB"))).collect();
        let (t, n, _) = texts(&many).unwrap();
        assert_eq!((t.as_str(), n.as_str()), ("Přišlo 5 souborů z NTB", "0, 1, 2 …"));
        assert_eq!(texts(&[f("a", None), f("b", Some("NTB"))]).unwrap().0, "Přišly 2 soubory");
    }
}
