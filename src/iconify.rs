//! Online icons from Iconify (https://iconify.design), used exactly as
//! published. The only thing filled in is `currentColor`, which an SVG
//! leaves to whoever draws it; Resobar gives it the icon's line color.
//!
//! An icon is named `iconify:<set>:<name>`. Once picked, its SVG is kept in
//! %APPDATA%\Resobar\icons\<set>\<name>.svg, so it never needs the network again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

const API: &str = "https://api.iconify.design";
const PREFIX: &str = "iconify:";
/// How many results one online search asks for.
pub const LIMIT: usize = 160;

/// One online search result.
pub struct Found {
    /// `iconify:<set>:<name>`
    pub id: String,
    /// The icon set's name and license, for the picker's footer.
    pub set: String,
    pub license: String,
    /// The complete SVG document, as published.
    pub svg: String,
}

pub fn is_online(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// Splits `iconify:<set>:<name>`, refusing anything that isn't a plain name
/// (they become file names).
fn split(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix(PREFIX)?;
    let (set, name) = rest.split_once(':')?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    (ok(set) && ok(name)).then_some((set, name))
}

fn cache_file(id: &str) -> Option<PathBuf> {
    let (set, name) = split(id)?;
    Some(
        crate::config::dir()
            .join("icons")
            .join(set)
            .join(format!("{name}.svg")),
    )
}

/// Keeps a picked icon on disk.
pub fn save(id: &str, svg: &str) -> bool {
    let Some(file) = cache_file(id) else {
        return false;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(file, svg).is_ok()
}

fn load(id: &str) -> Option<String> {
    std::fs::read_to_string(cache_file(id)?).ok()
}

/// The SVG with `currentColor` given a color.
pub fn colored(svg: &str, color: slint::Color) -> String {
    let hex = format!(
        "#{:02x}{:02x}{:02x}",
        color.red(),
        color.green(),
        color.blue()
    );
    svg.replace("currentColor", &hex)
}

thread_local! {
    static IMAGES: RefCell<HashMap<(String, u32), slint::Image>> = RefCell::new(HashMap::new());
}

/// A picked online icon, ready to draw, or None if it isn't saved.
pub fn image(id: &str, color: slint::Color) -> Option<slint::Image> {
    if !is_online(id) {
        return None;
    }
    let key = (id.to_string(), color.as_argb_encoded());
    if let Some(img) = IMAGES.with(|m| m.borrow().get(&key).cloned()) {
        return Some(img);
    }
    let svg = load(id)?;
    let img = slint::Image::load_from_svg_data(colored(&svg, color).as_bytes()).ok()?;
    IMAGES.with(|m| {
        let mut m = m.borrow_mut();
        // A handful of picked icons in a few colors; keep it from growing
        // forever if colors keep changing.
        if m.len() > 256 {
            m.clear();
        }
        m.insert(key, img.clone());
    });
    Some(img)
}

/// Draws a search result's SVG for the picker.
pub fn preview(svg: &str, color: slint::Color) -> Option<slint::Image> {
    slint::Image::load_from_svg_data(colored(svg, color).as_bytes()).ok()
}

// ---------------------------------------------------------------------------
// Searching (runs off the UI thread)
// ---------------------------------------------------------------------------

/// Searches Iconify and fetches every result's SVG. None if it couldn't be
/// reached.
pub fn search(query: &str) -> Option<Vec<Found>> {
    let url = format!("{API}/search?query={}&limit={LIMIT}", encode(query.trim()));
    let (ids, sets) = parse_search(&get(&url)?)?;

    // One request per icon set, run side by side.
    let mut by_set: Vec<(String, Vec<String>)> = Vec::new();
    for id in &ids {
        let Some((set, name)) = id.split_once(':') else {
            continue;
        };
        match by_set.iter_mut().find(|(s, _)| s == set) {
            Some((_, names)) => names.push(name.to_string()),
            None => by_set.push((set.to_string(), vec![name.to_string()])),
        }
    }
    let bodies: HashMap<String, String> = std::thread::scope(|s| {
        let jobs: Vec<_> = by_set
            .iter()
            .map(|(set, names)| {
                s.spawn(move || {
                    let mut names = names.clone();
                    names.sort();
                    let url = format!("{API}/{set}.json?icons={}", names.join(","));
                    get(&url)
                        .map(|json| icon_svgs(&json))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(name, svg)| (format!("{set}:{name}"), svg))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        jobs.into_iter()
            .filter_map(|j| j.join().ok())
            .flatten()
            .collect()
    });

    Some(
        ids.into_iter()
            .filter_map(|id| {
                let svg = bodies.get(&id)?.clone();
                let set = id.split(':').next().unwrap_or("");
                let (set_name, license) = sets.get(set).cloned().unwrap_or_default();
                Some(Found {
                    id: format!("{PREFIX}{id}"),
                    set: set_name,
                    license,
                    svg,
                })
            })
            .collect(),
    )
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Result ids (`set:name`) and each set's (name, license).
type SearchResult = (Vec<String>, HashMap<String, (String, String)>);

fn parse_search(json: &str) -> Option<SearchResult> {
    let v: Value = serde_json::from_str(json).ok()?;
    let ids = v
        .get("icons")?
        .as_array()?
        .iter()
        .filter_map(|i| i.as_str().map(String::from))
        .collect();
    let mut sets = HashMap::new();
    if let Some(cols) = v.get("collections").and_then(Value::as_object) {
        for (prefix, info) in cols {
            let name = info.get("name").and_then(Value::as_str).unwrap_or(prefix);
            let license = info
                .get("license")
                .and_then(|l| l.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("");
            sets.insert(prefix.clone(), (name.to_string(), license.to_string()));
        }
    }
    Some((ids, sets))
}

/// Every icon in an icon-data response as a complete SVG document, following
/// aliases and their flips and turns the way Iconify defines them.
pub(crate) fn icon_svgs(json: &str) -> Vec<(String, String)> {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let num = |o: &Value, k: &str| o.get(k).and_then(Value::as_f64);
    let flag = |o: &Value, k: &str| o.get(k).and_then(Value::as_bool).unwrap_or(false);
    let def_w = num(&v, "width").unwrap_or(16.0);
    let def_h = num(&v, "height").unwrap_or(16.0);
    let def_l = num(&v, "left").unwrap_or(0.0);
    let def_t = num(&v, "top").unwrap_or(0.0);
    let empty = serde_json::Map::new();
    let icons = v.get("icons").and_then(Value::as_object).unwrap_or(&empty);
    let aliases = v
        .get("aliases")
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    let mut out = Vec::new();
    for name in icons.keys().chain(aliases.keys()) {
        // Walk alias -> parent, gathering overrides (nearest wins) and
        // adding up turns and flips.
        let mut cur = name.as_str();
        let (mut w, mut h, mut l, mut t) = (None, None, None, None);
        let (mut rotate, mut hflip, mut vflip) = (0i64, false, false);
        let mut body = None;
        for _ in 0..8 {
            let node = icons.get(cur).or_else(|| aliases.get(cur));
            let Some(node) = node else { break };
            w = w.or(num(node, "width"));
            h = h.or(num(node, "height"));
            l = l.or(num(node, "left"));
            t = t.or(num(node, "top"));
            rotate += node.get("rotate").and_then(Value::as_i64).unwrap_or(0);
            hflip ^= flag(node, "hFlip");
            vflip ^= flag(node, "vFlip");
            if let Some(b) = node.get("body").and_then(Value::as_str) {
                body = Some(b);
                break;
            }
            match node.get("parent").and_then(Value::as_str) {
                Some(p) => cur = p,
                None => break,
            }
        }
        let Some(body) = body else { continue };
        let svg = document(
            body,
            l.unwrap_or(def_l),
            t.unwrap_or(def_t),
            w.unwrap_or(def_w),
            h.unwrap_or(def_h),
            rotate,
            hflip,
            vflip,
        );
        out.push((name.clone(), svg));
    }
    out
}

/// Wraps an icon body in an `<svg>`, as Iconify's own renderer does.
#[allow(clippy::too_many_arguments)]
fn document(
    body: &str,
    mut x: f64,
    mut y: f64,
    mut w: f64,
    mut h: f64,
    rotate: i64,
    hflip: bool,
    vflip: bool,
) -> String {
    let mut rotate = rotate.rem_euclid(4);
    let mut transforms: Vec<String> = Vec::new();
    if hflip {
        if vflip {
            rotate = (rotate + 2) % 4;
        } else {
            transforms.push(format!("translate({} {})", x + w, y));
            transforms.push("scale(-1 1)".into());
            x = 0.0;
            y = 0.0;
        }
    } else if vflip {
        transforms.push(format!("translate({} {})", x, y + h));
        transforms.push("scale(1 -1)".into());
        x = 0.0;
        y = 0.0;
    }
    match rotate {
        1 => {
            let c = h / 2.0 + y;
            transforms.insert(0, format!("rotate(90 {c} {c})"));
        }
        2 => transforms.insert(0, format!("rotate(180 {} {})", w / 2.0 + x, h / 2.0 + y)),
        3 => {
            let c = w / 2.0 + x;
            transforms.insert(0, format!("rotate(-90 {c} {c})"));
        }
        _ => {}
    }
    if rotate % 2 == 1 {
        if x != y {
            std::mem::swap(&mut x, &mut y);
        }
        if w != h {
            std::mem::swap(&mut w, &mut h);
        }
    }
    let body = if transforms.is_empty() {
        body.to_string()
    } else {
        format!("<g transform=\"{}\">{body}</g>", transforms.join(" "))
    };
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         viewBox=\"{x} {y} {w} {h}\" width=\"{w}\" height=\"{h}\">{body}</svg>"
    )
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn get(url: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Foundation::Uri;
    use windows::Web::Http::HttpClient;
    let client = HttpClient::new().ok()?;
    let uri = Uri::CreateUri(&HSTRING::from(url)).ok()?;
    let text = client.GetStringAsync(&uri).ok()?.get().ok()?;
    Some(text.to_string())
}

#[cfg(not(windows))]
fn get(_url: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_safe_file_names() {
        assert_eq!(split("iconify:mdi:home"), Some(("mdi", "home")));
        assert_eq!(split("iconify:mdi:../x"), None);
        assert_eq!(split("iconify::home"), None);
        assert_eq!(split("home"), None);
    }

    #[test]
    fn search_response() {
        let json = r#"{"icons":["mdi:home","lucide:house"],"total":2,
            "collections":{"mdi":{"name":"Material Design Icons","license":{"title":"Apache 2.0"}},
            "lucide":{"name":"Lucide","license":{"title":"ISC"}}}}"#;
        let (ids, sets) = parse_search(json).unwrap();
        assert_eq!(ids, vec!["mdi:home", "lucide:house"]);
        assert_eq!(sets["lucide"].1, "ISC");
    }

    #[test]
    fn icon_data_and_aliases() {
        let json = r#"{"prefix":"x","width":24,"height":24,
            "icons":{"a":{"body":"<path d=\"M1 1h2\" fill=\"currentColor\"/>"},
                     "b":{"body":"<circle r=\"2\"/>","width":32}},
            "aliases":{"c":{"parent":"a","hFlip":true}}}"#;
        let svgs: HashMap<_, _> = icon_svgs(json).into_iter().collect();
        assert!(svgs["a"].contains("viewBox=\"0 0 24 24\""));
        assert!(svgs["a"].contains("<path d=\"M1 1h2\" fill=\"currentColor\"/>"));
        assert!(svgs["b"].contains("viewBox=\"0 0 32 24\""));
        assert!(svgs["c"].contains("scale(-1 1)"));
        let red = colored(&svgs["a"], slint::Color::from_rgb_u8(255, 0, 0));
        assert!(red.contains("fill=\"#ff0000\""));
    }

    #[test]
    fn query_encoding() {
        assert_eq!(encode("game controller"), "game%20controller");
        assert_eq!(encode("a&b"), "a%26b");
    }
}
