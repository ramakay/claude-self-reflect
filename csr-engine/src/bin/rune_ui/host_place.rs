//! Which column and row of the terminal's window the panel starts at.
//!
//! A cell can be a part pixel wide: 32.5 pixels in the laptop's Warp. Every other column then
//! starts on half a pixel, and a picture placed there is smeared over two (`HostCell::first`). A
//! pane cannot ask where it is. herdr knows: `pane layout` gives the pane's place inside the tab,
//! and herdr's client keeps the width of the sidebar left of it in a file (herdr 0.9.5,
//! `client/shell/preferences.rs`, `client/shell/config.rs` and `ui/panes.rs`).
//!
//! Any doubt gives None, and the panel is drawn as if it did not know.
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The panel's first cell, counted from 0. `row` is None while only the column is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub col: u32,
    pub row: Option<u32>,
}

/// What this process knows of herdr, for a test to stand in.
pub(super) struct Sources<'a> {
    pub var: &'a dyn Fn(&str) -> Option<String>,
    pub read: &'a dyn Fn(&Path) -> Option<String>,
}

/// `me` and `layout`: this pane's id and herdr's answer to `pane layout`. `cols`: how wide the
/// pane is by its own terminal, so an answer from before a resize is not believed.
/// `CSR_RUNE_HOST_CELL=COLUMN,ROW` says it by hand.
pub(super) fn find(
    me_and_layout: Option<(&str, &str)>,
    cols: usize,
    from: &Sources,
) -> Option<Place> {
    if let Some(forced) = (from.var)("CSR_RUNE_HOST_CELL") {
        let (col, row) = forced.split_once(',')?;
        return Some(Place {
            col: col.trim().parse().ok()?,
            row: row.trim().parse().ok(),
        });
    }
    let (me, layout) = me_and_layout?;
    let answer: Value = serde_json::from_str(layout).ok()?;
    let layout = &answer["result"]["layout"];
    let config = config(from);
    let ui = |key: &str| config.as_ref()?.get("ui")?.get(key).cloned();
    let on = |key: &str, other: bool| ui(key).and_then(|v| v.as_bool()).unwrap_or(other);
    let number = |key: &str| ui(key).and_then(|v| v.as_integer()).map(|n| n as u64);
    // herdr's phone layout has no sidebar and another head.
    if layout["area"]["width"].as_u64()? <= number("mobile_width_threshold").unwrap_or(64) {
        return None;
    }
    let panes = layout["panes"].as_array()?;
    let many = panes.len() > 1;
    let pane = panes.iter().find(|p| p["pane_id"] == me)?;
    let side = |rect: &Value, key: &str| rect[key].as_u64();
    let zoomed = layout["zoomed"] == true;
    let rect = if zoomed {
        &layout["area"]
    } else {
        &pane["rect"]
    };
    let (x, y, wide) = (side(rect, "x")?, side(rect, "y")?, side(rect, "width")?);
    let style = ui("pane_borders");
    let framed = match style.as_ref() {
        None => many,
        Some(v) => match (v.as_bool(), v.as_str()) {
            (Some(yes), _) => yes && many,
            (_, Some("always")) => true,
            (_, Some("auto")) => many,
            (_, Some("off")) => false,
            _ => return None,
        },
    };
    let outer = on("pane_outer_borders", true);
    // The frame's left and top line, unless it is the tab's own edge and those are off.
    let line = |at: u64, first: u64| u64::from(framed && (outer || (!zoomed && at != first)));
    let least = |key: &str| panes.iter().filter_map(|p| side(&p["rect"], key)).min();
    let (left, top) = (line(x, least("x")?), line(y, least("y")?));
    // What is left of the pane's width: its right line and the scrollbar's column.
    if !(cols as u64..=cols as u64 + 2).contains(&wide.checked_sub(left)?) {
        return None;
    }
    let head = match ui("tab_bar_position").as_ref().and_then(|v| v.as_str()) {
        // With this set, the head is there or not by the number of tabs, which nothing here says.
        _ if on("hide_tab_bar_when_single_tab", false) => None,
        Some("bottom") => Some(0),
        _ => Some(1),
    };
    let bar = sidebar(from, &ui)?;
    Some(Place {
        col: (bar + x + left) as u32,
        row: head.map(|head| (head + y + top) as u32),
    })
}

fn config(from: &Sources) -> Option<toml::Table> {
    let path = (from.var)("HERDR_CONFIG_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            let dir = (from.var)("XDG_CONFIG_HOME").map(PathBuf::from);
            let dir = dir.or_else(|| Some(PathBuf::from((from.var)("HOME")?).join(".config")))?;
            Some(dir.join("herdr/config.toml"))
        })?;
    (from.read)(&path)?.parse().ok()
}

/// The columns herdr's sidebar takes: as the person dragged it, else as the config says.
fn sidebar(from: &Sources, ui: &dyn Fn(&str) -> Option<toml::Value>) -> Option<u64> {
    let socket = PathBuf::from((from.var)("HERDR_SOCKET_PATH")?);
    let state = (from.var)("XDG_STATE_HOME").map(PathBuf::from);
    let state = state.or_else(|| Some(PathBuf::from((from.var)("HOME")?).join(".local/state")))?;
    let name = own_file(&socket.with_file_name("herdr-client.sock"));
    let kept: Value = (from.read)(&state.join("herdr/client-shell").join(name))
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let number = |key: &str, other: u64| {
        ui(key)
            .and_then(|v| v.as_integer())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(other)
    };
    let folded = kept["sidebar_collapsed"]
        .as_bool()
        .unwrap_or_else(|| ui("sidebar_start_collapsed").and_then(|v| v.as_bool()) == Some(true));
    if folded {
        let hidden = ui("sidebar_collapsed_mode").is_some_and(|v| v.as_str() == Some("hidden"));
        return Some(if hidden { 0 } else { 4 });
    }
    let (min, max) = (
        number("sidebar_min_width", 18),
        number("sidebar_max_width", 36),
    );
    let width = kept["sidebar_width"].as_u64();
    let width = width.unwrap_or_else(|| number("sidebar_width", 26));
    (min <= max).then(|| width.clamp(min, max))
}

/// herdr's name for the file of the client on this socket.
fn own_file(socket: &Path) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in socket.to_string_lossy().as_bytes() {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
    }
    format!("local-{hash:016x}.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOCKET: &str = "/Users/one/.config/herdr/sessions/--work/herdr.sock";
    const LAYOUT: &str = r#"{"result":{"layout":{"area":{"height":32,"width":108,"x":0,"y":0},"panes":[
        {"pane_id":"w9:p1","rect":{"height":32,"width":67,"x":0,"y":0}},
        {"pane_id":"w9:pB","rect":{"height":32,"width":41,"x":67,"y":0}}],"zoomed":false}}}"#;

    fn place(
        layout: &str,
        cols: usize,
        config: &str,
        kept: Option<&str>,
        forced: Option<&str>,
    ) -> Option<Place> {
        let var = |key: &str| match key {
            "HOME" => Some("/Users/one".to_owned()),
            "HERDR_SOCKET_PATH" => Some(SOCKET.to_owned()),
            "CSR_RUNE_HOST_CELL" => forced.map(str::to_owned),
            _ => None,
        };
        let client = own_file(Path::new(
            "/Users/one/.config/herdr/sessions/--work/herdr-client.sock",
        ));
        let read = |path: &Path| match path.to_str()? {
            "/Users/one/.config/herdr/config.toml" => Some(config.to_owned()),
            p if p == format!("/Users/one/.local/state/herdr/client-shell/{client}") => {
                kept.map(str::to_owned)
            }
            _ => None,
        };
        find(
            Some(("w9:pB", layout)),
            cols,
            &Sources {
                var: &var,
                read: &read,
            },
        )
    }

    #[test]
    fn herdrs_name_for_a_clients_file() {
        // FNV-1a of nothing is its start value.
        assert_eq!(own_file(Path::new("")), "local-cbf29ce484222325.json");
        assert_eq!(own_file(Path::new("a")), "local-af63dc4c8601ec8c.json");
    }

    #[test]
    fn the_panel_finds_its_column_and_row() {
        let at = |col, row| Some(Place { col, row });
        let dragged = Some(r#"{"sidebar_width":18,"sidebar_collapsed":false}"#);
        // The owner's panel: a sidebar of 18, the agent's 67, one line of frame; the tabs' row.
        assert_eq!(place(LAYOUT, 38, "", dragged, None), at(86, Some(2)));
        // Never dragged: the config's width, or herdr's own.
        assert_eq!(
            place(LAYOUT, 38, "[ui]\nsidebar_width = 34\n", None, None),
            at(102, Some(2))
        );
        assert_eq!(place(LAYOUT, 38, "", None, None), at(94, Some(2)));
        // Folded.
        let folded = Some(r#"{"sidebar_width":18,"sidebar_collapsed":true}"#);
        assert_eq!(place(LAYOUT, 38, "", folded, None), at(72, Some(2)));
        let hidden = "[ui]\nsidebar_collapsed_mode = \"hidden\"\n";
        assert_eq!(place(LAYOUT, 38, hidden, folded, None), at(68, Some(2)));
        // No frame; tabs below; tabs that may be hidden.
        let bare = "[ui]\npane_borders = false\ntab_bar_position = \"bottom\"\n";
        assert_eq!(place(LAYOUT, 40, bare, dragged, None), at(85, Some(0)));
        let hides = "[ui]\nhide_tab_bar_when_single_tab = true\n";
        assert_eq!(place(LAYOUT, 38, hides, dragged, None), at(86, None));
        // By hand.
        assert_eq!(place("", 38, "", None, Some("67,1")), at(67, Some(1)));
    }

    #[test]
    fn a_doubt_is_no_place() {
        let dragged = Some(r#"{"sidebar_width":18}"#);
        // The answer is from before a resize: the pane is not that wide.
        assert_eq!(place(LAYOUT, 30, "", dragged, None), None);
        assert_eq!(place("not json", 38, "", dragged, None), None);
        assert_eq!(
            place(&LAYOUT.replace("w9:pB", "w9:pC"), 38, "", dragged, None),
            None
        );
        let phone = LAYOUT.replace("\"width\":108", "\"width\":60");
        assert_eq!(place(&phone, 38, "", dragged, None), None);
        assert_eq!(
            place(LAYOUT, 38, "[ui]\npane_borders = \"new\"\n", dragged, None),
            None
        );
    }
}
