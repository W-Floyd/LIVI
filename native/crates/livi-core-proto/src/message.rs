// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::input::Input;
use crate::patch::PatchOp;
use crate::state::{Appearance, Area, EvChargeEdit, EvScheduleEdit, Front, Screen, State};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ToCore {
    Hello { protocol: u32, client: String },
    Resync,
    Input { input: Input },
    Action { id: u32, action: Action },
    Path { path: String },
    Spectrum { on: bool },
    LinkSpeed { on: bool },
    Blur(Blur),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Blur {
    pub screen: Screen,
    pub band: Option<[f64; 4]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum FromCore {
    Welcome {
        protocol: u32,
        version: String,
        rev: u64,
        state: Box<State>,
    },
    Refused {
        reason: String,
    },
    Patch {
        rev: u64,
        ops: Vec<PatchOp>,
    },
    Reply {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Spectrum {
        bands: Vec<f32>,
    },
    OpenPage {
        path: String,
    },
    Key {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Action {
    SetConfig {
        patch: Value,
    },
    Show {
        screen: Screen,
        front: Front,
    },
    /// Where on `screen` the shell shows the phone: it lays its UI out there, live, if it can
    /// (`/sessions/area` says once it did).
    ProjectionArea {
        screen: Screen,
        #[serde(flatten)]
        area: Area,
    },
    Media {
        control: MediaControl,
    },
    PhoneMedia {
        control: MediaControl,
    },
    #[serde(rename_all = "camelCase")]
    Seek {
        position_ms: u32,
    },
    VideoPlay {
        playing: bool,
    },
    #[serde(rename_all = "camelCase")]
    VideoSeek {
        position_ms: u32,
    },
    VideoClose,
    SelectDevice {
        id: String,
    },
    ForgetDevice {
        id: String,
    },
    ConnectDevice {
        id: String,
    },
    AnswerPairing {
        id: u32,
        accept: bool,
    },
    NextDevice,
    SelectClusterLayout {
        layout: String,
    },
    StepClusterLayout {
        by: i32,
    },
    SetDate {
        year: i32,
        month: i32,
        day: i32,
    },
    SetTime {
        hour: i32,
        minute: i32,
        second: i32,
    },
    MoveClusterLayout {
        layout: String,
        by: i32,
    },
    ShowClusterLayout {
        layout: String,
        on: bool,
    },
    ImportMfi {
        file: MfiFile,
        path: String,
    },
    RemoveMfi {
        file: MfiFile,
    },
    ApplySettings,
    CheckUpdate,
    DownloadUpdate,
    InstallUpdate,
    AbortUpdate,
    DabScan,
    DabStopScan,
    #[serde(rename_all = "camelCase")]
    DabPlay {
        service_id: u32,
    },
    DabResume,
    DabPause,
    DabStop,
    #[serde(rename_all = "camelCase")]
    DabFavorite {
        service_id: u32,
        favorite: bool,
    },
    #[serde(rename_all = "camelCase")]
    DabHide {
        service_id: u32,
        hidden: bool,
    },
    #[serde(rename_all = "camelCase")]
    DabMove {
        service_id: u32,
        by: i32,
    },
    FmScan,
    FmPlay {
        khz: u32,
    },
    FmSeek {
        up: bool,
    },
    FmResume,
    PhoneResume,
    LineResume,
    LinePause,
    CdResume,
    CdPause,
    CdTrack {
        track: u32,
    },
    CdSeek {
        ms: u32,
    },
    CdShuffle,
    CdRepeat,
    CdEject,
    FilesOpen {
        path: String,
    },
    FilesPlay {
        path: String,
    },
    FilesResume,
    FilesPause,
    FilesSeek {
        ms: u32,
    },
    FilesShuffle,
    FilesRepeat,
    FmFavorite {
        khz: u32,
        favorite: bool,
    },
    FmHide {
        khz: u32,
        hidden: bool,
    },
    FmMove {
        khz: u32,
        by: i32,
    },
    SetDongleRadio {
        radio: Radio,
        on: bool,
    },
    PreconditionBattery {
        on: bool,
    },
    /// Changes the car's EV schedules through its car integration, only where it says it can
    /// (telemetry `evScheduleWrites`) and while parked.
    SetEvSchedule {
        set: EvScheduleEdit,
    },
    /// Changes the car's charge limits or AC charging current through its car integration, only
    /// where it says it can (telemetry `evChargeWrites`) and while parked.
    SetEvCharge {
        set: EvChargeEdit,
    },
    /// Day or night as the shell shows it now; its connection closing takes it back.
    SetAppearance {
        appearance: Appearance,
    },
    Quit,
    Restart,
    /// The host itself, not the core: on a head unit whose bootloader always starts the stock
    /// system, that is where it comes back up.
    Reboot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MfiFile {
    Certificate,
    Identity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaControl {
    PlayPause,
    Play,
    Pause,
    Next,
    Prev,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Radio {
    Wifi,
    Bt,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn action_on_the_wire() {
        for (action, wire) in [
            (
                Action::SetConfig {
                    patch: json!({ "huVolume": 1.0 }),
                },
                json!({ "kind": "setConfig", "patch": { "huVolume": 1.0 } }),
            ),
            (
                Action::SetAppearance {
                    appearance: crate::state::Appearance::Night,
                },
                json!({ "kind": "setAppearance", "appearance": "night" }),
            ),
        ] {
            let msg = ToCore::Action { id: 7, action };
            let wire = json!({ "type": "action", "id": 7, "action": wire });
            assert_eq!(serde_json::to_value(&msg).unwrap(), wire);
            assert_eq!(serde_json::from_value::<ToCore>(wire).unwrap(), msg);
        }
        assert!(
            serde_json::from_value::<Action>(
                json!({ "kind": "setAppearance", "appearance": "dusk" })
            )
            .is_err()
        );
    }

    #[test]
    fn unit_variants_carry_only_their_tag() {
        assert_eq!(
            serde_json::to_value(ToCore::Resync).unwrap(),
            json!({ "type": "resync" })
        );
        for (action, kind) in [(Action::Quit, "quit"), (Action::Reboot, "reboot")] {
            assert_eq!(
                serde_json::to_value(action).unwrap(),
                json!({ "kind": kind })
            );
        }
    }

    #[test]
    fn reply_leaves_out_a_missing_error() {
        let ok = FromCore::Reply { id: 3, error: None };
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({ "type": "reply", "id": 3 })
        );
        assert_eq!(
            serde_json::from_value::<FromCore>(json!({ "type": "reply", "id": 3 })).unwrap(),
            ok
        );
    }

    #[test]
    fn the_spectrum_goes_both_ways_in_its_own_messages() {
        let ask = ToCore::Spectrum { on: true };
        assert_eq!(
            serde_json::to_value(&ask).unwrap(),
            json!({ "type": "spectrum", "on": true })
        );
        let frame = FromCore::Spectrum {
            bands: vec![0.5, 1.0],
        };
        let wire = json!({ "type": "spectrum", "bands": [0.5, 1.0] });
        assert_eq!(serde_json::to_value(&frame).unwrap(), wire);
        assert_eq!(serde_json::from_value::<FromCore>(wire).unwrap(), frame);
    }

    #[test]
    fn the_projection_area_is_flat() {
        let area = Action::ProjectionArea {
            screen: Screen::Main,
            area: Area {
                x: 680,
                y: 80,
                width: 1240,
                height: 640,
            },
        };
        let wire = json!({ "kind": "projectionArea", "screen": "main", "x": 680, "y": 80, "width": 1240, "height": 640 });
        assert_eq!(serde_json::to_value(&area).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Action>(wire).unwrap(), area);
    }

    #[test]
    fn a_blur_band_names_its_screen() {
        let ask = ToCore::Blur(Blur {
            screen: Screen::Cluster,
            band: Some([0.0, 0.6, 1.0, 0.4]),
        });
        let wire = json!({ "type": "blur", "screen": "cluster", "band": [0.0, 0.6, 1.0, 0.4] });
        assert_eq!(serde_json::to_value(&ask).unwrap(), wire);
        assert_eq!(serde_json::from_value::<ToCore>(wire).unwrap(), ask);
    }

    #[test]
    fn mfi_files_travel_by_name() {
        let import = Action::ImportMfi {
            file: MfiFile::Identity,
            path: "/media/usb/identity.pk8".into(),
        };
        let wire =
            json!({ "kind": "importMfi", "file": "identity", "path": "/media/usb/identity.pk8" });
        assert_eq!(serde_json::to_value(&import).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Action>(wire).unwrap(), import);
        assert_eq!(
            serde_json::to_value(Action::RemoveMfi {
                file: MfiFile::Certificate
            })
            .unwrap(),
            json!({ "kind": "removeMfi", "file": "certificate" })
        );
    }

    #[test]
    fn unknown_message_is_rejected() {
        assert!(serde_json::from_value::<ToCore>(json!({ "type": "launchMissiles" })).is_err());
    }
}
