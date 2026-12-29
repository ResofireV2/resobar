//! Line icons (Tabler Icons, MIT license: assets/tabler-icons-LICENSE.txt).
//! Each line of the data file is `name|tags|svg path data` on a 24×24 grid,
//! drawn as 2-unit round strokes.

use std::sync::OnceLock;

static DATA: &str = include_str!("../assets/line-icons.txt");
/// Resobar's own line icons in the same style, for apps Tabler doesn't cover.
static OWN: &str = include_str!("../assets/resobar-icons.txt");

pub struct Icon {
    pub name: &'static str,
    pub tags: &'static str,
    pub path: &'static str,
}

fn all() -> &'static [Icon] {
    static ICONS: OnceLock<Vec<Icon>> = OnceLock::new();
    ICONS.get_or_init(|| {
        let mut icons: Vec<Icon> = DATA
            .lines()
            .chain(OWN.lines())
            .filter_map(|l| {
                let mut parts = l.splitn(3, '|');
                Some(Icon {
                    name: parts.next()?,
                    tags: parts.next()?,
                    path: parts.next()?,
                })
            })
            .collect();
        icons.sort_by(|a, b| a.name.cmp(b.name));
        icons
    })
}

/// Path data for an icon, by name.
pub fn path(name: &str) -> Option<&'static str> {
    let icons = all();
    icons
        .binary_search_by(|i| i.name.cmp(name))
        .ok()
        .map(|i| icons[i].path)
}

/// The brand logos, alphabetically.
pub fn brands() -> Vec<&'static Icon> {
    all()
        .iter()
        .filter(|i| i.name.starts_with("brand-"))
        .collect()
}

/// Icons matching a search, best first: exact name, name start, name
/// contains, then tags.
pub fn search(query: &str, limit: usize) -> Vec<&'static Icon> {
    let q = query.trim().to_lowercase().replace(' ', "-");
    let icons = all();
    if q.is_empty() {
        return icons.iter().take(limit).collect();
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut hits: Vec<(u8, &Icon)> = icons
        .iter()
        .filter_map(|i| {
            let rank = if i.name == q {
                0
            } else if i.name.starts_with(&q) || i.name.starts_with(&format!("brand-{q}")) {
                1
            } else if i.name.contains(&q) {
                2
            } else if words
                .iter()
                .all(|w| i.tags.split(' ').any(|t| t.starts_with(&w.to_lowercase())))
            {
                3
            } else {
                return None;
            };
            Some((rank, i))
        })
        .collect();
    hits.sort_by_key(|(r, i)| (*r, i.name.len()));
    hits.into_iter().take(limit).map(|(_, i)| i).collect()
}

/// Picks a line icon for an app by its name or program, if there's a good one.
/// Apps with no match keep their own icon.
pub fn auto_match(app_name: &str, exe: &str) -> Option<&'static str> {
    let name = app_name.to_lowercase();
    let file = exe
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim_end_matches(".exe")
        .to_lowercase();
    // (word in the app's name or program file, icon)
    const TABLE: &[(&str, &str)] = &[
        // Drawn for Resobar (assets/resobar-icons.txt)
        ("zen", "resobar-zen"),
        ("freetube", "resobar-freetube"),
        ("thunderbird", "resobar-thunderbird"),
        ("gog galaxy", "resobar-gog"),
        ("galaxyclient", "resobar-gog"),
        ("epic games", "resobar-epic"),
        ("epicgameslauncher", "resobar-epic"),
        ("ubisoft", "resobar-ubisoft"),
        ("ubisoftconnect", "resobar-ubisoft"),
        ("affinity photo", "resobar-affinity-photo"),
        ("affinity designer", "resobar-affinity-designer"),
        ("affinity publisher", "resobar-affinity-publisher"),
        ("hey", "hand-stop"),
        // Your apps
        ("envelop", "seedling"),
        ("narraloom", "letter-n"),
        ("gantry", "rocket"),
        // Browsers
        ("vivaldi", "brand-vivaldi"),
        ("opera", "brand-opera"),
        ("firefox", "brand-firefox"),
        ("chrome", "brand-chrome"),
        ("msedge", "brand-edge"),
        ("microsoft edge", "brand-edge"),
        ("safari", "brand-safari"),
        // Games
        ("steam", "brand-steam"),
        ("xbox", "brand-xbox"),
        ("amazon", "brand-amazon"),
        ("itch", "brand-itch"),
        ("minecraft", "brand-minecraft"),
        ("discord", "brand-discord"),
        ("twitch", "brand-twitch"),
        ("unity", "brand-unity"),
        ("blender", "brand-blender"),
        // Media and chat
        ("spotify", "brand-spotify"),
        ("youtube", "brand-youtube"),
        ("vlc", "brand-vlc"),
        ("telegram", "brand-telegram"),
        ("whatsapp", "brand-whatsapp"),
        ("signal", "brand-signal"),
        ("slack", "brand-slack"),
        ("teams", "brand-teams"),
        ("zoom", "brand-zoom"),
        ("skype", "brand-skype"),
        ("netflix", "brand-netflix"),
        // Work
        ("visual studio code", "brand-vscode"),
        ("vs code", "brand-vscode"),
        ("code", "brand-vscode"),
        ("visual studio", "brand-visual-studio"),
        ("github", "brand-github"),
        ("git", "brand-git"),
        ("notion", "brand-notion"),
        ("figma", "brand-figma"),
        ("dropbox", "brand-dropbox"),
        ("onedrive", "brand-onedrive"),
        ("google drive", "brand-google-drive"),
        ("docker", "brand-docker"),
        ("android studio", "brand-android"),
        ("python", "brand-python"),
        // Windows
        ("microsoft store", "building-store"),
        ("file explorer", "folder"),
        ("explorer", "folder"),
        ("settings", "settings"),
        ("control panel", "adjustments"),
        ("task manager", "activity"),
        ("terminal", "terminal-2"),
        ("powershell", "terminal-2"),
        ("command prompt", "terminal"),
        ("cmd", "terminal"),
        ("notepad", "notes"),
        ("calculator", "calculator"),
        ("paint", "brush"),
        ("photos", "photo"),
        ("camera", "camera"),
        ("snipping tool", "cut"),
        ("clock", "clock"),
        ("alarms", "alarm"),
        ("calendar", "calendar"),
        ("weather", "cloud"),
        ("maps", "map"),
        ("media player", "player-play"),
        ("sound recorder", "microphone"),
        ("recycle bin", "trash"),
        ("windows", "brand-windows"),
    ];
    // Whole words only, so "code" doesn't match "Unicode".
    let has_word = |text: &str, word: &str| {
        text.match_indices(word).any(|(i, _)| {
            let before = text[..i].chars().last();
            let after = text[i + word.len()..].chars().next();
            !before.is_some_and(|c| c.is_alphanumeric())
                && !after.is_some_and(|c| c.is_alphanumeric())
        })
    };
    TABLE
        .iter()
        .find(|(word, _)| has_word(&name, word) || file == *word)
        .and_then(|(_, icon)| path(icon).map(|_| *icon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_and_finds() {
        assert!(all().len() > 5000);
        assert!(path("brand-steam").is_some());
        assert!(path("no-such-icon").is_none());
        assert!(search("steam", 3).iter().any(|i| i.name == "brand-steam"));
        assert!(search("mail", 50).iter().any(|i| i.name == "mail"));
    }

    #[test]
    fn matches_apps() {
        assert_eq!(
            auto_match("Steam", r"c:\steam\steam.exe"),
            Some("brand-steam")
        );
        assert_eq!(auto_match("File Explorer", ""), Some("folder"));
        assert_eq!(auto_match("Vivaldi", ""), Some("brand-vivaldi"));
        assert_eq!(auto_match("Envelop", ""), Some("seedling"));
        assert_eq!(
            auto_match("Thunderbird", r"c:\x\thunderbird.exe"),
            Some("resobar-thunderbird")
        );
        assert_eq!(
            auto_match("Affinity Photo 2", ""),
            Some("resobar-affinity-photo")
        );
        assert_eq!(auto_match("GOG GALAXY", ""), Some("resobar-gog"));
        assert_eq!(auto_match("HEY", ""), Some("hand-stop"));
        assert_eq!(auto_match("Photos", ""), Some("photo"));
        assert_eq!(auto_match("Unicode Viewer", ""), None);
    }
}
