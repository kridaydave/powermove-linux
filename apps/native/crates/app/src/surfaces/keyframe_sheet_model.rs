//! Portable keyframe-sheet model: command mapping, labels, typed fields and
//! kernel edit preparation. Platform presenters only render the `Surface` and
//! feed the edited text back here.

use crate::dialogs::{
    MixedNumber, ScaleDraft, VelocityDraft,
    kernel::{Context as Dialog, DialogError, PreparedEdit},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Value,
    Velocity,
    Scale,
}
impl Kind {
    pub fn of(command: &str) -> Option<Self> {
        match command {
            "keyframeValue" => Some(Self::Value),
            "keyframeVelocity" => Some(Self::Velocity),
            "scaleKeyframes" => Some(Self::Scale),
            _ => None,
        }
    }
}
/// A property's display name from its track id: `position.x` reads `Position X`.
pub fn property_label(track: &str) -> String {
    let vertex = track
        .strip_prefix(".d.paths.")
        .and_then(|rest| rest.split_once(".vertices."))
        .or_else(|| track.strip_prefix(".masks.")?.split_once(".path.vertices."));
    if let Some((_, vertex)) = vertex
        && let Some((index, channel)) = vertex.split_once(".p.")
        && let Ok(index) = index.parse::<usize>()
        && let Some(number) = index.checked_add(1)
    {
        return pm_eval::address::vertex_label(number, channel);
    }
    track
        .rsplit("p.")
        .next()
        .unwrap_or(track)
        .split(['.', '_'])
        .map(|word| {
            let mut letters = word.chars();
            letters.next().map_or(String::new(), |first| {
                first.to_uppercase().chain(letters).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}
/// Everything the worker needs from a sheet, read on main.
#[derive(Clone, Debug, PartialEq)]
pub struct Fields {
    pub value: String,
    pub time: String,
    pub incoming: [String; 2],
    pub outgoing: [String; 2],
}
impl Fields {
    /// `text` reads a field by the id its surface gave it.
    pub fn read(text: impl Fn(&str) -> String) -> Self {
        Self {
            value: text("value"),
            time: text("time"),
            incoming: [text("in.speed"), text("in.influence")],
            outgoing: [text("out.speed"), text("out.influence")],
        }
    }
    pub fn velocity(&self) -> VelocityDraft {
        VelocityDraft {
            incoming_speed: MixedNumber::parsed_input(&self.incoming[0]),
            incoming_influence: MixedNumber::parsed_input(&self.incoming[1]),
            outgoing_speed: MixedNumber::parsed_input(&self.outgoing[0]),
            outgoing_influence: MixedNumber::parsed_input(&self.outgoing[1]),
        }
    }
}
fn scale_draft(fields: &Fields) -> ScaleDraft {
    ScaleDraft {
        time_percent: fields.time.trim().parse().unwrap_or(f64::NAN),
        value_percent: fields.value.trim().parse().unwrap_or(f64::NAN),
        ..ScaleDraft::default()
    }
}

/// `None` when the sheet has nothing to change.
pub fn prepare(
    context: &Dialog,
    kind: Kind,
    ids: &[String],
    fields: &Fields,
) -> Result<PreparedEdit, DialogError> {
    match kind {
        Kind::Value => context.values(ids, &MixedNumber::parsed_input(&fields.value)),
        Kind::Velocity => context.velocity(ids, &fields.velocity()),
        Kind::Scale => context.scale(ids, &scale_draft(fields)),
    }
}

#[cfg(test)]
mod tests {
    use super::{Fields, Kind, property_label, scale_draft};
    use crate::dialogs::{MixedNumber, ScaleDraft, VelocityDraft};
    use crate::surfaces::dialog_model::{DialogId, WindowId};
    use std::collections::BTreeMap;
    /// What a person typed into the surface's own fields. An id the surface
    /// doesn't have reads blank, as `OpenSheet::text` does.
    fn typed(
        fields: &[crate::surfaces::dialog_model::Field],
        text: &[&str],
    ) -> BTreeMap<String, String> {
        fields
            .iter()
            .map(|f| f.id.clone())
            .zip(text.iter().map(|t| (*t).to_owned()))
            .collect()
    }
    #[test]
    fn velocity_reads_the_ids_its_surface_creates() {
        let number = MixedNumber::new(&[1.]);
        let surface = VelocityDraft {
            incoming_speed: number.clone(),
            incoming_influence: number.clone(),
            outgoing_speed: number.clone(),
            outgoing_influence: number,
        }
        .surface(DialogId("k".into()), WindowId("w".into()), 1, "");
        let typed = typed(&surface.fields, &["50", "80", "60", "70"]);
        let draft = Fields::read(|id| typed.get(id).cloned().unwrap_or_default()).velocity();
        assert_eq!(draft.incoming_speed.parsed(), Ok(Some(50.)));
        assert_eq!(draft.incoming_influence.parsed(), Ok(Some(80.)));
        assert_eq!(draft.outgoing_speed.parsed(), Ok(Some(60.)));
        assert_eq!(draft.outgoing_influence.parsed(), Ok(Some(70.)));
    }
    #[test]
    fn scale_reads_the_ids_its_surface_creates() {
        let surface = ScaleDraft::default().surface(DialogId("k".into()), WindowId("w".into()));
        let typed = typed(&surface.fields, &["50", "200"]);
        let fields = Fields::read(|id| typed.get(id).cloned().unwrap_or_default());
        assert_eq!((fields.time.as_str(), fields.value.as_str()), ("50", "200"));
    }

    #[test]
    fn scale_parser_trims_the_same_text_validation_accepts() {
        let fields = Fields {
            time: " 50 ".into(),
            value: " 200\n".into(),
            incoming: [String::new(), String::new()],
            outgoing: [String::new(), String::new()],
        };
        let draft = scale_draft(&fields);
        assert_eq!(draft.time_percent, 50.);
        assert_eq!(draft.value_percent, 200.);
        assert!(draft.valid());
    }
    #[test]
    fn commands_map_to_their_sheets() {
        assert_eq!(Kind::of("keyframeValue"), Some(Kind::Value));
        assert_eq!(Kind::of("keyframeVelocity"), Some(Kind::Velocity));
        assert_eq!(Kind::of("scaleKeyframes"), Some(Kind::Scale));
        assert_eq!(Kind::of("delete"), None);
    }
    #[test]
    fn property_labels_read_like_the_inspector() {
        assert_eq!(property_label("position.x"), "Position X");
        assert_eq!(property_label("p.opacity"), "Opacity");
    }

    #[test]
    fn vertex_keyframe_labels_use_the_authored_vertex_index() {
        assert_eq!(property_label(".d.paths.1.vertices.2.p.x"), "Vertex 3 x");
        assert_eq!(property_label(".masks.0.path.vertices.1.p.y"), "Vertex 2 y");
    }
}
