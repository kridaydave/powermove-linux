//! Portable native-control vocabulary shared by the AppKit host and the GPUI
//! control implementation. Values intentionally stay `serde_json::Value`: the
//! v4 surface contract carries strings, numbers, booleans, indices and key
//! events through that one model-driven shape.
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Popup,
    /// A pop-up bezel whose searchable menu is supplied by its panel.
    PopupTrigger,
    Checkbox,
    /// One radio button; its group is the caller's.
    Radio,
    Switch,
    Push,
    /// `options` are the segments (`"label"` or `"symbol"` with a `"label"`
    /// for accessibility); the value is the selected index.
    Segmented,
    /// A slider. Its one option is its range (`{"min","max","step","log"}`);
    /// without one the value is 0–1.
    Slider,
    /// `label` is the field's placeholder and the value its text, sent as it
    /// is typed. Navigation/commit keys are sent as `{"key": …}`.
    Search,
    /// A plain one-line field. `symbol` is its content-type hint (`email` or
    /// `code`); a code accepts at most six ASCII digits.
    Text,
    /// A colour well whose value is `#rrggbb`.
    Well,
}

/// A slider's value range. A logarithmic one moves its track in ln(value),
/// so each equal pull multiplies the value (brightness, size).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub log: bool,
}
impl Range {
    /// From the slider's single option (`{"min","max","step","log"}`).
    pub fn of(options: &[Value]) -> Self {
        let o = options.first().cloned().unwrap_or(Value::Null);
        let n = |k: &str, d: f64| o[k].as_f64().filter(|v| v.is_finite()).unwrap_or(d);
        let (min, max) = (n("min", 0.), n("max", 1.));
        let log = o["log"] == true && min > 0. && max > min;
        Self {
            min,
            max: max.max(min),
            step: n("step", 0.).max(0.),
            log,
        }
    }
    pub fn position(self, value: f64) -> f64 {
        let v = value.clamp(self.min, self.max);
        if self.log { v.ln() } else { v }
    }
    pub fn value(self, position: f64) -> f64 {
        let v = if self.log { position.exp() } else { position };
        let v = if self.step > 0. {
            (v / self.step).round() * self.step
        } else {
            // Three significant digits: a pull lands on a value one can read.
            let digits = 2 - v.abs().max(1e-9).log10().floor() as i32;
            let scale = 10f64.powi(digits.max(0));
            (v * scale).round() / scale
        };
        v.clamp(self.min, self.max)
    }
    /// One arrow-key step: the declared step, else 1/20 of the track.
    pub fn nudge(self, value: f64, up: bool) -> f64 {
        let sign = if up { 1. } else { -1. };
        if self.log {
            let span = (self.max.ln() - self.min.ln()) / 20.;
            return self
                .value((self.position(value) + sign * span).clamp(self.min.ln(), self.max.ln()));
        }
        let step = if self.step > 0. {
            self.step
        } else {
            (self.max - self.min) / 20.
        };
        self.value((value + sign * step).clamp(self.min, self.max))
    }
}

/// The value assistive technology reads: up to three significant digits,
/// trailing zeros trimmed.
pub fn readable(v: f64) -> String {
    let digits = (2 - v.abs().max(1e-9).log10().floor() as i32).clamp(0, 6) as usize;
    let text = format!("{v:.digits$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// The borrowed control specification the control constructors take.
pub struct ControlSpec<'a> {
    pub kind: Kind,
    pub label: &'a str,
    pub identifier: &'a str,
    pub value: &'a Value,
    pub options: Vec<Value>,
    pub disabled: bool,
    pub default: bool,
    pub destructive: bool,
    /// A borderless pop-up sized to its title, for panel bars (the viewer's
    /// zoom and resolution); rows and sheets keep the bezel at `value_column`.
    pub inline: bool,
    /// An inline pop-up titled in the secondary ink: an option under the
    /// content it qualifies (a composer's option bar, a list's sort). A bar
    /// of controls keeps the primary ink, so its titles never read disabled.
    pub quiet: bool,
    /// A pull-down (the menu drops below a title that names the value, as
    /// the Project header's picker): its first item is the title.
    pub pull: bool,
    /// The view's one accent action: a push button tinted with this colour.
    pub tint: Option<u32>,
    /// A push button's leading SF Symbol. On a search field, its shortcut
    /// (`⌘F`): the field is then the view's one prominent search, drawn large
    /// with the shortcut at its trailing end while it is empty.
    pub symbol: Option<&'a str>,
    /// A push button with the system's liquid glass bezel at the large size
    /// (macOS 26 and later; the plain bezel before): a surface's one raised
    /// action. A segmented control in the system's capsule at the large
    /// size: a header's one mode switch.
    pub glass: bool,
    /// In a row's value column: as high as a value well. A pop-up has no
    /// bezel there and fills the well its row draws under it, so it is the
    /// same well as the fields beside it; a segmented control is the small
    /// size.
    pub well: bool,
}

/// The owned form of [`ControlSpec`], for platform objects that outlive the
/// surface publication they were built from.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlSpecData {
    pub kind: Kind,
    pub label: String,
    pub identifier: String,
    pub value: Value,
    pub options: Vec<Value>,
    pub disabled: bool,
    pub default: bool,
    pub destructive: bool,
    pub inline: bool,
    pub quiet: bool,
    pub pull: bool,
    pub tint: Option<u32>,
    pub symbol: Option<String>,
    pub glass: bool,
    pub well: bool,
}

impl ControlSpecData {
    pub fn new(kind: Kind, label: &str, identifier: &str, value: Value) -> Self {
        Self {
            kind,
            label: label.into(),
            identifier: identifier.into(),
            value,
            options: Vec::new(),
            disabled: false,
            default: false,
            destructive: false,
            inline: false,
            quiet: false,
            pull: false,
            tint: None,
            symbol: None,
            glass: false,
            well: false,
        }
    }

    pub fn as_spec(&self) -> ControlSpec<'_> {
        ControlSpec {
            kind: self.kind,
            label: &self.label,
            identifier: &self.identifier,
            value: &self.value,
            options: self.options.clone(),
            disabled: self.disabled,
            default: self.default,
            destructive: self.destructive,
            inline: self.inline,
            quiet: self.quiet,
            pull: self.pull,
            tint: self.tint,
            symbol: self.symbol.as_deref(),
            glass: self.glass,
            well: self.well,
        }
    }
}

impl From<ControlSpec<'_>> for ControlSpecData {
    fn from(spec: ControlSpec<'_>) -> Self {
        Self {
            kind: spec.kind,
            label: spec.label.into(),
            identifier: spec.identifier.into(),
            value: spec.value.clone(),
            options: spec.options,
            disabled: spec.disabled,
            default: spec.default,
            destructive: spec.destructive,
            inline: spec.inline,
            quiet: spec.quiet,
            pull: spec.pull,
            tint: spec.tint,
            symbol: spec.symbol.map(str::to_owned),
            glass: spec.glass,
            well: spec.well,
        }
    }
}

/// The value a row stands for (a plain string row is its own value).
pub fn row_value(option: &Value) -> &Value {
    option.get("v").unwrap_or(option)
}

/// The row title in the same order the AppKit control used: object `label`,
/// then a plain string row, otherwise empty.
pub fn row_title(option: &Value) -> &str {
    option
        .get("label")
        .and_then(Value::as_str)
        .or_else(|| option.as_str())
        .unwrap_or("")
}

/// `#RRGGBBAA` for the hex colour spellings the shell accepts (`#RGB`,
/// `#RGBA`, `#RRGGBB` and `#RRGGBBAA`, with the leading `#` optional).
pub(crate) fn hex_rgba(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#').unwrap_or(text);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |index: usize| {
        hex.as_bytes()
            .get(index)
            .copied()
            .and_then(|b| (b as char).to_digit(16))
    };
    let pair = |index: usize| Some((digit(index)? << 4) | digit(index + 1)?);
    let duplicated = |index: usize| digit(index).map(|d| (d << 4) | d);
    match hex.len() {
        3 => Some((duplicated(0)? << 24) | (duplicated(1)? << 16) | (duplicated(2)? << 8) | 0xff),
        4 => Some(
            (duplicated(0)? << 24)
                | (duplicated(1)? << 16)
                | (duplicated(2)? << 8)
                | duplicated(3)?,
        ),
        6 => Some((pair(0)? << 24) | (pair(2)? << 16) | (pair(4)? << 8) | 0xff),
        8 => Some((pair(0)? << 24) | (pair(2)? << 16) | (pair(4)? << 8) | pair(6)?),
        _ => None,
    }
}

/// Rows are the same menu rows when their values are pairwise identical;
/// title/detail-only changes may update rows in place while a menu is open.
pub fn same_row_values(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| row_value(a) == row_value(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn owned_spec_round_trips_the_borrowed_contract() {
        let value = json!("b");
        let spec = ControlSpec {
            kind: Kind::Popup,
            label: "Format",
            identifier: "format",
            value: &value,
            options: vec![json!({"label":"B","v":"b"})],
            disabled: false,
            default: false,
            destructive: false,
            inline: true,
            quiet: true,
            pull: true,
            tint: Some(0x3366ff),
            symbol: Some("chevron.down"),
            glass: true,
            well: true,
        };
        let owned = ControlSpecData::from(spec);
        let borrowed = owned.as_spec();
        assert_eq!(borrowed.kind, Kind::Popup);
        assert_eq!(borrowed.label, "Format");
        assert_eq!(borrowed.identifier, "format");
        assert_eq!(borrowed.value, &json!("b"));
        assert_eq!(borrowed.options, vec![json!({"label":"B","v":"b"})]);
        assert!(
            borrowed.inline && borrowed.quiet && borrowed.pull && borrowed.glass && borrowed.well
        );
        assert_eq!(borrowed.tint, Some(0x3366ff));
        assert_eq!(borrowed.symbol, Some("chevron.down"));
    }

    #[test]
    fn slider_ranges_quantize_linear_and_log_values() {
        let linear = Range::of(&[json!({"min":2.,"max":4.,"step":0.5})]);
        assert_eq!(linear.value(linear.position(3.24)), 3.0);
        let log = Range::of(&[json!({"min":1.,"max":100.,"log":true})]);
        assert_eq!(log.value(log.position(10.)), 10.);
        assert!(log.nudge(10., true) > 10.);
    }

    #[test]
    fn hex_colours_keep_their_alpha() {
        assert_eq!(hex_rgba("#ff000080"), Some(0xff000080));
        assert_eq!(hex_rgba("#f008"), Some(0xff000088));
        assert_eq!(hex_rgba("#ff0000"), Some(0xff0000ff));
        assert_eq!(hex_rgba("#f00"), Some(0xff0000ff));
        assert_eq!(hex_rgba("ff000080"), Some(0xff000080));
        assert_eq!(hex_rgba("#ff00"), Some(0xffff0000));
        assert_eq!(hex_rgba("#ff"), None);
        assert_eq!(hex_rgba("#ff0000gg"), None);
    }

    #[test]
    fn readable_trims_trailing_zeros() {
        assert_eq!(readable(1.5), "1.5");
        assert_eq!(readable(2.0), "2");
    }
}
