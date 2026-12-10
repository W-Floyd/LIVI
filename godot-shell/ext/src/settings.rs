//! LIVI's settings as the stock UI has them (livi-ui-model's tree and view), driven from the
//! shell: a stack into the tree, the screen it shows as plain JSON for GDScript, and the core
//! messages each touch sends, as livi-ui's settings controller sends them.

mod browser;

use std::path::{Path, PathBuf};

use livi_core_proto::message::{Action, MfiFile, Radio as CoreRadio, ToCore};
use livi_ui_model::i18n::Strings;
use livi_ui_model::settings::custom::Watch;
use livi_ui_model::settings::custom::files::Wanted;
use livi_ui_model::settings::custom::icon;
use livi_ui_model::settings::node::Radio;
use livi_ui_model::settings::schema;
use livi_ui_model::settings::view::{
    Change, Facts, Local, Presence, Row, RowKind, Screen, Settings,
};
use serde_json::{Value, json};

use browser::{Browser, Picked};

/// Inline steppers stop here: past it, a number opens its own page with coarser steps.
/// What a touch sends the core: an action, or a message of its own (link speed).
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Act(Action),
    Msg(ToCore),
}

const INLINE_STEPS: f64 = 60.0;

pub struct Controller {
    model: Settings,
    /// Into the tree; empty is the section list, `[section, ...]` below it.
    stack: Vec<usize>,
    strings: Strings,
    rows: Vec<Row>,
    /// The date or time wheels' picks, taken when their page opens: the clock ticks on under
    /// them, and a wheel turned sends all of them.
    wheels: Option<Vec<usize>>,
    watching: Vec<Watch>,
    /// A page's Import open: its folders replace the page until a file is picked or Up leaves.
    browser: Option<Browser>,
    /// Where the browser starts; empty is home and the mounted volumes.
    pub browse_roots: Vec<PathBuf>,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    pub fn new() -> Self {
        Self {
            model: Settings::new(schema()).with_facts(Facts {
                name: "LIVI".into(),
                source: "https://github.com/f-io/LIVI".into(),
                license: "GPL-3.0-or-later".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                sha: "dev".into(),
                ..Facts::default()
            }),
            stack: Vec::new(),
            strings: Strings::new("en"),
            rows: Vec::new(),
            wheels: None,
            watching: Vec::new(),
            browser: None,
            browse_roots: Vec::new(),
        }
    }

    /// The screen at the stack, for the page to draw; also what later row indices refer to.
    pub fn view(&mut self, state: &Value) -> Value {
        let lang = state["config"]["language"].as_str().unwrap_or("en");
        if self.strings.lang() != lang {
            self.strings = Strings::new(lang);
        }
        if self.model.screen(&self.stack, state, &self.strings).is_none() {
            self.stack.clear();
        }
        let t = &self.strings;
        let sections: Vec<Value> = match self.model.screen(&[], state, t) {
            Some(Screen::List { rows, .. }) => rows
                .iter()
                .map(|r| json!({ "label": r.label, "icon": r.icon, "enabled": r.enabled }))
                .collect(),
            _ => Vec::new(),
        };
        let mut titles: Vec<String> = (1..=self.stack.len())
            .filter_map(|n| {
                let node = self.model.node(&self.stack[..n])?;
                Some(livi_ui_model::settings::view::label(
                    t,
                    node.page_title.as_ref().unwrap_or(&node.label),
                ))
            })
            .collect();
        if let Some(b) = &self.browser {
            titles.push(b.title(t));
        }
        let mut out = json!({
            "depth": self.stack.len(),
            "section": self.stack.first().map_or(-1, |&i| i as i64),
            "sections": sections,
            "titles": titles,
            // Core says when a change waits for Apply (a phone session to restart).
            "apply": state["system"]["applyPending"].as_bool().unwrap_or(false),
            "applyText": t.t("settings.apply", "Apply"),
            // The page shows the clock: draw it again each second.
            "ticks": self.model.watches(&self.stack).contains(&Watch::Clock),
        });
        let Some(mut screen) = self.model.screen(&self.stack, state, t) else {
            return out;
        };
        if let Some(b) = &self.browser {
            screen = Screen::List { title: b.title(t), rows: b.rows(t) };
        }
        if !matches!(screen, Screen::Wheels { .. }) {
            self.wheels = None;
        }
        let body = match screen {
            Screen::List { rows, .. } => {
                let shown: Vec<Value> = rows.iter().map(|r| self.row_json(r, state)).collect();
                self.rows = rows;
                json!({ "kind": "list", "rows": shown })
            }
            Screen::Select { options, .. } => json!({
                "kind": "select",
                "options": options.iter().map(|p| json!({ "label": p.label, "selected": p.selected, "offline": p.offline })).collect::<Vec<_>>(),
            }),
            Screen::Number { value, min, max, step, text, .. } => json!({
                "kind": "number", "value": value, "min": min, "max": max, "step": step, "text": text,
            }),
            Screen::Text { value, min_len, max_len, url, .. } => json!({
                "kind": "text", "value": value, "minLen": min_len, "maxLen": max_len, "url": url,
                // Stock shows it plain; the shell's keyboard hides it until asked.
                "secret": self.model.node(&self.stack).is_some_and(|n| n.path.to_ascii_lowercase().contains("password")),
            }),
            Screen::Color { value, .. } => json!({ "kind": "color", "value": value }),
            Screen::Slider { level, text, .. } => json!({ "kind": "slider", "level": level, "text": text }),
            Screen::Wheels { wheels, .. } => {
                let at = self.wheels.get_or_insert_with(|| wheels.iter().map(|w| w.at).collect());
                json!({
                    "kind": "wheels",
                    "wheels": wheels.iter().zip(at.iter()).map(|(w, at)| json!({ "items": w.items, "at": at })).collect::<Vec<_>>(),
                })
            }
            Screen::Calibration { .. } => json!({ "kind": "unsupported" }),
            Screen::Custom { .. } => json!({ "kind": "unsupported" }),
        };
        if let (Value::Object(o), Value::Object(b)) = (&mut out, body) {
            o.extend(b);
        }
        out
    }

    fn row_json(&self, r: &Row, state: &Value) -> Value {
        let mut v = plain_row(r);
        if self.browser.is_some() {
            return v;
        }
        // LIVI's own UI's colours: the shell's colours are its theme's (Look), so not offered here.
        let mut here = self.stack.clone();
        here.push(r.node);
        if self.model.node(&here).and_then(|n| n.route_key()).is_some_and(|k| SHELL_HIDDEN.contains(&k)) {
            v["hidden"] = json!(true);
        }
        let opens = r.kind == RowKind::Route
            || r.kind == RowKind::Custom
            || (r.kind == RowKind::Value && self.model.opens(&self.stack, r.node));
        v["opens"] = json!(opens && r.change.is_none() && r.action.is_none());
        // Stock's restart and power-off pages act as they open: the shell asks first.
        let mut below = self.stack.clone();
        below.push(r.node);
        let acts = |a: &[Action]| {
            r.kind == RowKind::Route
                && self.model.watches(&below).iter().any(|w| matches!(w, Watch::Act(x) if a.contains(x)))
        };
        v["confirms"] = json!(
            acts(&[Action::Restart, Action::Reboot, Action::Quit])
                || matches!(r.local, Some(Local::Confirm(_)))
        );
        // The unit's bootloader starts the stock system; the page greys it while driving.
        if acts(&[Action::Reboot]) {
            v["parkedOnly"] = json!(true);
            v["detail"] = json!("Starts again in the head unit's stock system");
        }
        // What the row's own page would show, so a short choice or a small number can be set
        // in place instead of a page away.
        if r.kind == RowKind::Value && r.change.is_none() && r.action.is_none() {
            let mut at = self.stack.clone();
            at.push(r.node);
            match self.model.screen(&at, state, &self.strings) {
                Some(Screen::Select { options, .. }) => {
                    v["options"] = options
                        .iter()
                        .map(|p| json!({ "label": p.label, "selected": p.selected }))
                        .collect();
                }
                Some(Screen::Number { value, min: Some(lo), max: Some(hi), step, text, .. })
                    if (hi - lo) / step <= INLINE_STEPS =>
                {
                    v["number"] = json!({ "value": value, "min": lo, "max": hi, "step": step, "text": text });
                }
                Some(Screen::Slider { level, text, .. }) => {
                    v["slider"] = json!({ "level": level, "text": text });
                }
                Some(Screen::Text { .. }) => v["edit"] = json!("text"),
                Some(Screen::Color { .. }) => v["edit"] = json!("color"),
                _ => {}
            }
        }
        v
    }

    /// The sections' list: `-1` closes any section.
    pub fn open_section(&mut self, i: i64) -> Vec<Out> {
        self.browser = None;
        self.stack = if i < 0 { Vec::new() } else { vec![i as usize] };
        Vec::new()
    }

    /// A row that opens its page.
    pub fn open(&mut self, row: usize) -> Vec<Out> {
        if self.browser.is_some() {
            return Vec::new();
        }
        if let Some(r) = self.rows.get(row)
            && self.model.opens(&self.stack, r.node)
        {
            self.stack.push(r.node);
        }
        Vec::new()
    }

    /// Up one page, not past the section.
    pub fn back(&mut self) -> Vec<Out> {
        if let Some(b) = &mut self.browser {
            if !b.up() {
                self.browser = None;
            }
            return Vec::new();
        }
        if self.stack.len() > 1 {
            self.stack.pop();
        }
        Vec::new()
    }

    pub fn toggle(&mut self, row: usize, state: &Value) -> Vec<Out> {
        let Some(r) = self.rows.get(row).filter(|r| r.enabled).cloned() else {
            return Vec::new();
        };
        if let Some(change) = r.change {
            let mut out = vec![change];
            out.extend(r.action.map(Change::Act));
            return send(out);
        }
        send(self.model.toggle(&self.stack, r.node, state).into_iter().collect())
    }

    /// A button, item, device or file row: its action, its change, or both; an Import opens the
    /// browser, and a file picked in it is imported as stock imports it.
    pub fn press(&mut self, row: usize) -> Vec<Out> {
        let Some(r) = self.rows.get(row).filter(|r| r.enabled).cloned() else {
            return Vec::new();
        };
        let mut changes: Vec<Change> = r.action.map(Change::Act).into_iter().chain(r.change).collect();
        match r.local {
            Some(Local::Browse(wanted)) => self.browser = Some(Browser::open(wanted, &self.browse_roots)),
            Some(Local::PickEntry(n)) => {
                if let Some(Picked::File(wanted, path)) = self.browser.as_mut().and_then(|b| b.pick(n)) {
                    let got = picked(wanted, &path);
                    if !got.is_empty() {
                        self.browser = None;
                    }
                    changes.extend(got);
                }
            }
            Some(Local::Open(keys)) => {
                if let Some(stack) = self.model.find(keys) {
                    self.stack = stack;
                }
            }
            Some(Local::Back) => return self.back(),
            // The page asked first (`confirms`): this press is the yes.
            Some(Local::Confirm(ask)) => {
                changes.push(Change::Act(ask.action));
                let keys: Vec<&str> = ask.then_open.split('/').collect();
                if let Some(stack) = self.model.find(&keys) {
                    self.stack = stack;
                }
            }
            _ => {}
        }
        send(changes)
    }

    /// A row's tool (forget, favourite, hide, move, show): its action, as stock's tool buttons.
    pub fn tool(&mut self, row: usize, tool: usize) -> Vec<Out> {
        self.rows
            .get(row)
            .and_then(|r| r.tools.get(tool))
            .filter(|t| t.enabled)
            .map(|t| vec![act(t.action.clone())])
            .unwrap_or_default()
    }

    /// An option of the select page open now (`row < 0`), or of a row's select set in place.
    /// The select page closes once picked, as stock's does.
    pub fn pick(&mut self, row: i64, option: usize, state: &Value) -> Vec<Out> {
        let at = match self.child(row) {
            Some(at) => at,
            None => return Vec::new(),
        };
        let changes = self.model.pick(&at, option, state, &self.strings);
        if row < 0 && !changes.is_empty() {
            self.stack.pop();
        }
        send(changes)
    }

    /// A slider row (`row >= 0`) or the slider page open now, at `level` in 0..1.
    pub fn level(&mut self, row: i64, level: f32) -> Vec<Out> {
        let index = if row < 0 { None } else { self.rows.get(row as usize).map(|r| r.node) };
        if row >= 0 && index.is_none() {
            return Vec::new();
        }
        send(self.model.level(&self.stack, index, level).into_iter().collect())
    }

    /// A number as shown (in the row's unit), for the number page open now or a row's stepper.
    pub fn number(&mut self, row: i64, value: f64, state: &Value) -> Vec<Out> {
        match self.child(row) {
            Some(at) => send(self.model.number(&at, value, state).into_iter().collect()),
            None => Vec::new(),
        }
    }

    /// Typed text for the text page open now (`row < 0`, which closes once taken, as stock's
    /// does) or a row's own; nothing when the field's rules refuse it.
    pub fn text(&mut self, row: i64, text: &str, state: &Value) -> Vec<Out> {
        let Some(at) = self.child(row) else { return Vec::new() };
        let change = self.model.text(&at, text, state);
        if row < 0 && change.is_some() {
            self.stack.pop();
        }
        send(change.into_iter().collect())
    }

    /// A date or time wheel turned to `item`: sets the clock to all the wheels' picks.
    pub fn wheel(&mut self, wheel: usize, item: usize) -> Vec<Out> {
        let Some(at) = self.wheels.as_mut() else { return Vec::new() };
        let Some(w) = at.get_mut(wheel) else { return Vec::new() };
        *w = item;
        send(self.model.clock(&self.stack, at).into_iter().collect())
    }

    /// Restarts the phone sessions with the waiting settings.
    pub fn apply(&mut self) -> Vec<Out> {
        vec![act(Action::ApplySettings)]
    }

    /// What the custom pages on the screen open now watch (link speed, an update check, and
    /// stock's restart and power-off pages, which act on opening), started and stopped as the
    /// stack moves; `leaving` stops them all.
    pub fn follow_watches(&mut self, leaving: bool) -> Vec<Out> {
        let now = if leaving { Vec::new() } else { self.model.watches(&self.stack) };
        let before = std::mem::replace(&mut self.watching, now.clone());
        let mut out = Vec::new();
        for w in before.iter().filter(|w| !now.contains(w)) {
            if *w == Watch::LinkSpeed {
                out.push(Out::Msg(ToCore::LinkSpeed { on: false }));
            }
        }
        for w in now.iter().filter(|w| !before.contains(w)) {
            match w {
                Watch::LinkSpeed => out.push(Out::Msg(ToCore::LinkSpeed { on: true })),
                Watch::Act(a) => out.push(act(a.clone())),
                // The date and time page: the shell redraws it on the core's state updates.
                Watch::Clock => {}
            }
        }
        out
    }

    /// The stack to the select or number node: the open page (`row < 0`) or a row's child.
    fn child(&self, row: i64) -> Option<Vec<usize>> {
        if row < 0 {
            return Some(self.stack.clone());
        }
        let r = self.rows.get(row as usize)?;
        let mut at = self.stack.clone();
        at.push(r.node);
        Some(at)
    }
}

/// livi-ui's `picked`: the browser's file as the change its page wants.
fn picked(wanted: Wanted, path: &Path) -> Vec<Change> {
    let mfi = |file| vec![Change::Act(Action::ImportMfi { file, path: path.to_string_lossy().into_owned() })];
    match wanted {
        Wanted::Picture => match browser::import_icon(path) {
            Ok(pngs) => vec![Change::Config(icon::icons(pngs))],
            Err(e) => {
                eprintln!("settings: icon import {} failed: {e}", path.display());
                Vec::new()
            }
        },
        Wanted::Certificate => mfi(MfiFile::Certificate),
        Wanted::Identity => mfi(MfiFile::Identity),
    }
}

/// LIVI's Material icon names to the shell's (`Icons`); empty where the shell draws none.
fn glyph(material: &str) -> &'static str {
    match material {
        "Close" => "close",
        "StarRounded" => "star",
        "StarBorderRounded" => "star_outline",
        "VisibilityRounded" => "eye",
        "VisibilityOffRounded" => "eye_off",
        "ExpandLess" => "chevron_up",
        "ExpandMore" => "chevron_down",
        "PhoneIphone" => "phone",
        "Android" => "android",
        "DirectionsCar" => "car",
        "CableOutlined" => "usb",
        "WifiOutlined" => "wifi",
        "FolderOutlined" => "folder",
        "ImageOutlined" | "VerifiedUserOutlined" | "KeyOutlined" => "file",
        _ => "",
    }
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn kind_name(k: RowKind) -> &'static str {
    match k {
        RowKind::Route => "route",
        RowKind::Value => "value",
        RowKind::Switch => "switch",
        RowKind::Slider => "slider",
        RowKind::KeyBinding => "keyBinding",
        RowKind::Custom => "custom",
        RowKind::Devices => "devices",
        RowKind::Info => "info",
        RowKind::Button => "button",
        RowKind::Progress => "progress",
        RowKind::Item => "item",
        RowKind::Device => "device",
        RowKind::Picture => "picture",
        RowKind::Pick => "pick",
        RowKind::Curve => "curve",
    }
}

/// Settings pages the shell leaves out, by their route.
const SHELL_HIDDEN: &[&str] = &["ui-colors"];

fn plain_row(r: &Row) -> Value {
    // Stock's touch calibration runs on its own full-screen targets, which the shell lacks.
    let calibrates = matches!(r.local, Some(Local::CalibrateTouch(_)));
    let mut v = json!({
        "kind": kind_name(r.kind),
        "label": r.label,
        "icon": r.icon,
        "value": r.value,
        "checked": r.checked,
        "level": r.level,
        "enabled": r.enabled && !calibrates,
        "swatch": r.swatch,
        "button": r.button,
        "outlined": r.outlined,
        "dimmed": r.dimmed,
        "mono": r.mono,
        "alert": r.alert,
        "acts": r.action.is_some()
            || r.change.is_some()
            || matches!(r.local, Some(Local::Browse(_) | Local::PickEntry(_))),
    });
    if let Some(local) = &r.local {
        v["local"] = json!(match local {
            Local::ToProjection => "projection",
            Local::Back => "back",
            Local::Confirm(_) => "confirm",
            Local::Open(_) => "open",
            Local::Browse(_) => "browse",
            Local::PickEntry(_) => "file",
            Local::CalibrateTouch(_) => "calibrate",
        });
    }
    if calibrates {
        v["detail"] = json!("Needs LIVI's own screen");
    }
    if r.kind == RowKind::Curve {
        v["curve"] = curve(r);
    }
    if let Some(g) = r.icon.map(glyph).filter(|g| !g.is_empty()) {
        v["glyph"] = json!(g);
    }
    if let Some(d) = &r.device {
        v["device"] = json!({
            "protocol": glyph(d.protocol_icon),
            "transport": d.transport_icon.map(glyph),
            "battery": d.battery.map(|b| b.0),
            "charging": d.battery.is_some_and(|b| b.1),
            "signal": d.signal,
            "presence": match d.presence {
                Presence::Active => "active",
                Presence::Available => "available",
                Presence::Offline => "offline",
            },
        });
    }
    if let Some(b) = &r.badge {
        v["badge"] = json!({ "initials": b.initials, "color": hex(b.color), "logo": b.logo });
    }
    if !r.tools.is_empty() {
        v["tools"] = r
            .tools
            .iter()
            .map(|t| {
                json!({
                    "icon": glyph(t.icon),
                    "label": t.label,
                    "on": t.on,
                    "tint": t.tint.map(hex),
                    "enabled": t.enabled,
                    "switch": t.switch,
                    // Stock forgets or removes at once; the shell asks again first.
                    "confirms": matches!(t.action, Action::ForgetDevice { .. } | Action::RemoveMfi { .. }),
                })
            })
            .collect();
    }
    v
}

/// An EQ curve row for drawing: its line and dots as fractions of the plot, 0,0 top left, and
/// where 0 dB sits.
fn curve(r: &Row) -> Value {
    use livi_ui_model::settings::custom::eq::{HEIGHT, WIDTH, curve_path};
    // The path is "M x y L x y ...", in WIDTH × HEIGHT.
    let points = |path: &str| -> Vec<[f64; 2]> {
        let n: Vec<f64> = path.split_whitespace().filter_map(|w| w.parse().ok()).collect();
        n.chunks_exact(2).map(|p| [p[0] / WIDTH, p[1] / HEIGHT]).collect()
    };
    let zero = points(&curve_path(&Default::default())).first().map_or(0.5, |p| p[1]);
    json!({
        "line": points(&r.value),
        "zero": zero,
        "dots": r.points.iter().map(|d| json!({ "x": d.x, "y": d.y, "label": d.label, "on": d.on, "picked": d.picked })).collect::<Vec<_>>(),
    })
}

fn act(a: Action) -> Out {
    Out::Act(a)
}

/// livi-ui's `send`: each change as the action that carries it.
fn send(changes: Vec<Change>) -> Vec<Out> {
    changes
        .into_iter()
        .map(|c| match c {
            Change::Config(patch) => act(Action::SetConfig { patch }),
            Change::DongleOn(radio) => act(Action::SetDongleRadio {
                radio: match radio {
                    Radio::Wifi => CoreRadio::Wifi,
                    Radio::Bt => CoreRadio::Bt,
                },
                on: true,
            }),
            Change::Act(a) => act(a),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use livi_core_proto::state::State;

    use super::*;

    fn state(partial: Value) -> Value {
        State::filled(partial)
    }

    fn row(view: &Value, label: &str) -> usize {
        view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .position(|r| r["label"] == label)
            .unwrap_or_else(|| panic!("no row {label} in {}", view["rows"]))
    }

    fn section(c: &mut Controller, s: &Value, label: &str) -> Value {
        let v = c.view(s);
        let i = v["sections"].as_array().unwrap().iter().position(|r| r["label"] == label).unwrap();
        c.open_section(i as i64);
        c.view(s)
    }

    fn set(patch: Value) -> Out {
        Out::Act(Action::SetConfig { patch })
    }

    /// Two phones: an iPhone shown now over Wi-Fi, a Pixel offline.
    fn phones() -> Value {
        json!({ "devices": [
            { "id": "a", "name": "iPhone", "protocol": "carplay", "lastTransport": "wifi",
              "status": "active", "batteryLevel": 54.4, "batteryCharging": true, "signalStrength": 3, "session": 1 },
            { "id": "b", "model": "Pixel 8", "protocol": "androidauto", "lastTransport": "usb", "status": "offline", "session": 2 },
        ] })
    }

    /// Opens a section, then each page below it by its row's label.
    fn path(c: &mut Controller, s: &Value, pages: &[&str]) -> Value {
        let mut v = section(c, s, pages[0]);
        for p in &pages[1..] {
            c.open(row(&v, p));
            v = c.view(s);
        }
        v
    }

    /// Each touch sends what stock's settings UI sends for it, and leaves the page where it was.
    #[test]
    fn touches_send_what_stock_sends() {
        type Touch = fn(&mut Controller, usize, &Value) -> Vec<Out>;
        let press: Touch = |c, r, _| c.press(r);
        let toggle: Touch = |c, r, s| c.toggle(r, s);
        let tool0: Touch = |c, r, _| c.tool(r, 0);
        let fm = json!({ "fm": { "stations": [{ "khz": 99500, "name": "Rock" }, { "khz": 101100, "name": "Jazz", "favorite": true }] } });
        type Case = (&'static [&'static str], &'static str, Value, Touch, Vec<Out>);
        let cases: Vec<Case> = vec![
            (&["Appearance"], "Dark Mode", json!({ "config": { "darkMode": true } }),
                toggle, vec![set(json!({ "darkMode": false }))]),
            (&["Appearance"], "Phone Appearance", json!({}),
                |c, r, s| c.pick(r as i64, 2, s), vec![set(json!({ "appearanceMode": "night" }))]),
            (&["Audio"], "Sampling Frequency", json!({}),
                |c, r, s| c.pick(r as i64, 0, s), vec![set(json!({ "samplingFrequency": 0 }))]),
            (&["Audio"], "Head Unit", json!({}),
                |c, r, _| c.level(r as i64, 0.25), vec![set(json!({ "huVolume": 0.25 }))]),
            (&["Audio"], "Disable Audio", json!({ "config": { "disableAudioOutput": false } }),
                toggle, vec![set(json!({ "disableAudioOutput": true }))]),
            (&["Audio"], "Max Audio Lag", json!({}),
                |c, r, s| c.number(r as i64, 500.0, s), vec![set(json!({ "audioBacklogMaxMs": 500 }))]),
            (&["Audio"], "Audio Lag After a Skip", json!({}),
                |c, r, s| c.number(r as i64, 0.0, s), vec![set(json!({ "audioBacklogTargetMs": 0 }))]),
            // A phone with a session is shown; one offline is not, but either can be forgotten.
            (&["Devices"], "iPhone", phones(), press, vec![act(Action::SelectDevice { id: "a".into() })]),
            (&["Devices"], "iPhone", phones(), tool0, vec![act(Action::ForgetDevice { id: "a".into() })]),
            (&["Devices"], "Pixel 8", phones(), press, vec![]),
            (&["Devices"], "Pixel 8", phones(), tool0, vec![act(Action::ForgetDevice { id: "b".into() })]),
            (&["General", "FM"], "0 stations", json!({ "fm": { "receiver": "RTL2832U" } }), press, vec![act(Action::FmScan)]),
            (&["General", "FM", "Station list"], "Rock · 99.5 MHz", fm.clone(), tool0,
                vec![act(Action::FmFavorite { khz: 99500, favorite: true })]),
            (&["General", "FM", "Station list"], "Jazz · 101.1 MHz", fm.clone(), |c, r, _| c.tool(r, 2),
                vec![act(Action::FmMove { khz: 101100, by: -1 })]),
            // The last station cannot move down.
            (&["General", "FM", "Station list"], "Jazz · 101.1 MHz", fm, |c, r, _| c.tool(r, 3), vec![]),
            (&["General", "MFi", "Certificate"], "Identity", json!({ "mfi": { "identity": true } }), tool0,
                vec![act(Action::RemoveMfi { file: MfiFile::Identity })]),
            (&["Car", "Battery Preconditioning"], "Precondition Battery",
                json!({ "config": { "batteryPreconditioning": "auto" } }), toggle,
                vec![act(Action::PreconditionBattery { on: true })]),
            (&["System", "Software Update"], "Check for Updates", json!({}), press, vec![act(Action::CheckUpdate)]),
            // Acts as its page opens, as stock's restart does.
            (&["System"], "Reboot", json!({}), |c, r, _| {
                c.open(r);
                let out = c.follow_watches(false);
                c.back();
                out
            }, vec![act(Action::Reboot)]),
            // Typed on the field's page, which then closes; refused when too short.
            (&["General", "Connections"], "Car Name", json!({}), |c, r, s| {
                c.open(r);
                c.text(-1, "Kia", s)
            }, vec![set(json!({ "carName": "Kia" }))]),
            (&["General", "Connections", "Wi-Fi"], "Wi-Fi Password", json!({}),
                |c, r, s| c.text(r as i64, "short", s), vec![]),
            (&["Appearance", "UI Icon"], "UI Icon", json!({ "config": { "carplayIcon180": "abc" } }), press,
                vec![set(json!({ "carplayIcon120": "", "carplayIcon180": "", "carplayIcon256": "" }))]),
        ];
        for (pages, label, partial, touch, want) in cases {
            let s = state(partial);
            let mut c = Controller::new();
            let v = path(&mut c, &s, pages);
            assert_eq!(v["kind"], "list", "{pages:?}");
            let r = row(&v, label);
            assert_eq!(touch(&mut c, r, &s), want, "{pages:?} / {label}");
            assert_eq!(c.view(&s)["depth"], pages.len(), "{pages:?} / {label}");
        }
    }

    /// A phone's row carries what stock's device row shows, and asks again before forgetting.
    #[test]
    fn a_phone_row_shows_its_state() {
        let s = state(phones());
        let mut c = Controller::new();
        let v = section(&mut c, &s, "Devices");
        let shown = &v["rows"][row(&v, "iPhone")];
        assert_eq!(
            shown["device"],
            json!({ "protocol": "phone", "transport": "wifi", "battery": 54, "charging": true, "signal": 3, "presence": "active" })
        );
        assert_eq!((shown["local"].as_str(), shown["acts"].as_bool()), (Some("projection"), Some(true)));
        assert_eq!(shown["tools"][0]["icon"], "close");
        assert_eq!(shown["tools"][0]["confirms"], true);
        let off = &v["rows"][row(&v, "Pixel 8")];
        assert_eq!((off["device"]["protocol"].as_str(), off["device"]["presence"].as_str()), (Some("android"), Some("offline")));
        assert_eq!((off["enabled"].as_bool(), off["dimmed"].as_bool()), (Some(false), Some(true)));
        assert_eq!(off["tools"][0]["enabled"], true);
        let fm = state(json!({ "fm": { "stations": [{ "khz": 99500, "name": "Rock", "favorite": true }] } }));
        let st = path(&mut c, &fm, &["General", "FM", "Station list"]);
        let rock = &st["rows"][0];
        assert!(rock["badge"]["initials"].as_str().is_some_and(|i| !i.is_empty()));
        assert_eq!(rock["tools"][0]["icon"], "star");
        assert_eq!(rock["tools"][0]["tint"], "#ffa726");
        assert_eq!(rock["tools"][0]["confirms"], false);
    }

    /// Import opens a browser in the page; a file picked in it is imported as stock imports it,
    /// and Up from the folders' top leaves it.
    #[test]
    fn import_browses_for_the_file() {
        let root = std::env::temp_dir().join(format!("shell-settings-browse-{}", std::process::id()));
        let keys = root.join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::write(keys.join("identity.pk8"), b"x").unwrap();
        std::fs::write(keys.join("notes.txt"), b"x").unwrap();
        image::RgbaImage::from_pixel(400, 300, image::Rgba([0, 0, 255, 255])).save(keys.join("icon.png")).unwrap();
        let s = state(json!({ "mfi": {} }));
        let mut c = Controller::new();
        c.browse_roots = vec![root.clone()];
        let v = path(&mut c, &s, &["General", "MFi", "Certificate"]);
        assert_eq!(v["rows"][row(&v, "Identity")]["local"], "browse");
        c.press(row(&v, "Identity"));
        let v = c.view(&s);
        assert_eq!(v["titles"].as_array().unwrap().last().unwrap(), "Identity");
        c.press(row(&v, &root.file_name().unwrap().to_string_lossy()));
        { let v = c.view(&s); c.press(row(&v, "keys")) };
        let v = c.view(&s);
        let names: Vec<&str> = v["rows"].as_array().unwrap().iter().filter_map(|r| r["label"].as_str()).collect();
        assert_eq!(names, ["identity.pk8"]);
        assert_eq!(v["rows"][0]["glyph"], "file");
        let path_of = keys.join("identity.pk8").to_string_lossy().into_owned();
        assert_eq!(c.press(0), vec![act(Action::ImportMfi { file: MfiFile::Identity, path: path_of })]);
        assert_eq!(c.view(&s)["titles"], json!(["General", "MFi", "Certificate"]));
        // Up walks back out of the browser before leaving the page.
        { let v = c.view(&s); c.press(row(&v, "Identity")) };
        c.back();
        assert_eq!(c.view(&s)["titles"], json!(["General", "MFi", "Certificate"]));
        // A picture becomes the phone icon in its three sizes.
        let v = path(&mut c, &s, &["Appearance", "UI Icon"]);
        c.press(row(&v, "Import PNG"));
        c.view(&s);
        c.press(0);
        { let v = c.view(&s); c.press(row(&v, "keys")) };
        let out = { let v = c.view(&s); c.press(row(&v, "icon.png")) };
        let [Out::Act(Action::SetConfig { patch })] = out.as_slice() else {
            panic!("icon import sent {out:?}");
        };
        for k in ["carplayIcon120", "carplayIcon180", "carplayIcon256"] {
            assert!(patch[k].as_str().is_some_and(|b| !b.is_empty()), "{k}");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn short_choices_and_sliders_come_inline_and_pages_open() {
        let s = state(json!({}));
        let mut c = Controller::new();
        let v = section(&mut c, &s, "Appearance");
        let phone = &v["rows"][row(&v, "Phone Appearance")];
        assert_eq!(phone["options"].as_array().map(Vec::len), Some(3));
        let audio = section(&mut c, &s, "Audio");
        assert!(audio["rows"][row(&audio, "Head Unit")]["slider"]["level"].is_number());
        let v = section(&mut c, &s, "Appearance");
        assert_eq!(v["rows"][row(&v, "UI Colors")]["hidden"], true);
        assert!(v["rows"][row(&v, "Dark Mode")].get("hidden").is_none());
        c.open(row(&v, "UI Colors"));
        let colors = c.view(&s);
        assert_eq!((colors["depth"].as_u64(), colors["kind"].as_str()), (Some(2), Some("list")));
        assert_eq!(colors["titles"], json!(["Appearance", "UI Colors"]));
        c.back();
        assert_eq!(c.view(&s)["depth"], 1);
    }

    #[test]
    fn wheels_set_the_clock_and_the_eq_curve_is_drawn() {
        let s = state(json!({
            "config": { "eqEdit": "Car", "eqProfiles": { "Car": {} } },
        }));
        let mut c = Controller::new();
        // Date & Time shows on Linux only: reached by its route.
        c.stack = c.model.find(&["general", "dateTime"]).unwrap();
        assert_eq!(c.view(&s)["ticks"], true);
        c.stack = c.model.find(&["general", "dateTime", "date"]).unwrap();
        let v = c.view(&s);
        assert_eq!(v["kind"], "wheels");
        assert_eq!(v["wheels"].as_array().map(Vec::len), Some(3));
        assert_eq!(v["ticks"], false);
        let out = c.wheel(0, 0);
        assert!(matches!(&out[..], [Out::Act(Action::SetDate { day: 1, .. })]), "{out:?}");
        assert_eq!(c.view(&s)["wheels"][0]["at"], 0);

        c.stack = c.model.find(&["audio", "eq", "edit"]).unwrap();
        let v = c.view(&s);
        let curve = v["rows"].as_array().unwrap().iter().find(|r| r["kind"] == "curve").unwrap();
        let line = curve["curve"]["line"].as_array().unwrap();
        assert!(line.len() > 100);
        // A flat profile lies on the 0 dB line, end to end.
        assert_eq!(line[0], json!([0.0, curve["curve"]["zero"]]));
        assert_eq!(line[line.len() - 1][0], 1.0);
    }

    #[test]
    fn apply_shows_while_core_says_a_change_waits() {
        let mut c = Controller::new();
        for pending in [false, true] {
            let s = state(json!({ "system": { "applyPending": pending } }));
            assert_eq!(c.view(&s)["apply"], pending);
        }
        assert_eq!(c.apply(), vec![Out::Act(Action::ApplySettings)]);
    }
}
