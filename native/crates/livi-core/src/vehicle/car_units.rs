// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! The units the car shows (its cluster's speed and distance, its temperatures) kept in step with
//! LIVI's `speedUnit` and `temperatureUnit`, where the car integration says it can set them
//! (telemetry `carUnitWrites`). The car's units as it reports them (`carSpeedUnit`,
//! `carTemperatureUnit`, after any change, wherever made) become LIVI's settings; the user's
//! change of one goes to the car as a request at GET /navigation (`carUnitsRequest`), ended by
//! the integration's report (`carUnitsWrite`), as the EV schedule edits are. LIVI's settings are
//! never sent unasked: at start the car's are unknown until it reports a change.

use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::config::{Config, SpeedUnit, TemperatureUnit};
use livi_core_proto::state::{CarUnits, CarUnitsEdit, CarUnitsRequest};
use serde_json::{Map, Value, json};

use crate::server::Core;
use crate::vehicle::precondition::now_s;

/// How long a change waits for the car integration's word (two writes of 10 s each).
const ANSWER_WITHIN: u64 = 30;

/// The car's units as the integration last reported them; none for one not reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reported {
    pub speed: Option<SpeedUnit>,
    pub temperature: Option<TemperatureUnit>,
}

impl Reported {
    pub fn from(telemetry: &Map<String, Value>) -> Self {
        fn get<T: serde::de::DeserializeOwned>(t: &Map<String, Value>, k: &str) -> Option<T> {
            t.get(k)
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
        }
        Self {
            speed: get(telemetry, "carSpeedUnit"),
            temperature: get(telemetry, "carTemperatureUnit"),
        }
    }
}

/// LIVI's settings for what the car newly reports (`now` against `before`): the config patch,
/// none when they already agree.
pub fn follow_car(before: Reported, now: Reported, config: &Config) -> Option<Value> {
    let mut patch = Map::new();
    if let Some(s) = now
        .speed
        .filter(|s| now.speed != before.speed && *s != config.speed_unit)
    {
        patch.insert("speedUnit".into(), json!(s));
    }
    if let Some(t) = now
        .temperature
        .filter(|t| now.temperature != before.temperature && *t != config.temperature_unit)
    {
        patch.insert("temperatureUnit".into(), json!(t));
    }
    (!patch.is_empty()).then_some(Value::Object(patch))
}

/// The change to send for the user's new settings (`config`, changed from `before`): each unit
/// the user changed and the car does not report holding; none without one.
pub fn user_change(before: &Config, config: &Config, car: Reported) -> Option<CarUnitsEdit> {
    let edit = CarUnitsEdit {
        speed_unit: Some(config.speed_unit)
            .filter(|s| *s != before.speed_unit && car.speed != Some(*s)),
        temperature_unit: Some(config.temperature_unit)
            .filter(|t| *t != before.temperature_unit && car.temperature != Some(*t)),
    };
    (edit.speed_unit.is_some() || edit.temperature_unit.is_some()).then_some(edit)
}

/// The end of request `id` made at `at`, if the report or the time says so: ok and why.
fn ended(id: u64, at: u64, report: Option<&Value>, now: u64) -> Option<(bool, String)> {
    let report = report.filter(|r| r["id"].as_u64() == Some(id));
    let why = report
        .and_then(|r| r["why"].as_str())
        .unwrap_or_default()
        .to_string();
    match report.and_then(|r| r["state"].as_str()) {
        Some("confirmed") => Some((true, why)),
        Some("failed") => Some((false, why)),
        _ if now >= at + ANSWER_WITHIN => Some((false, "the car link did not answer".into())),
        _ => None,
    }
}

pub async fn follow(core: Arc<Core>) {
    let mut state = core.hub.watch();
    let (mut config, mut car) = {
        let s = state.borrow_and_update();
        (s.config.clone(), Reported::from(&s.telemetry))
    };
    let mut defer = false;
    loop {
        let (now_config, now_car, writes, request) = {
            let s = state.borrow_and_update();
            (
                s.config.clone(),
                Reported::from(&s.telemetry),
                s.telemetry.get("carUnitWrites") == Some(&Value::Bool(true)),
                s.car_units.request.clone(),
            )
        };
        if writes {
            if let Some(patch) = follow_car(car, now_car, &now_config) {
                println!("[car-units] the car's units: {patch}");
                if let Err(e) = core.set_config(&patch).await {
                    eprintln!("[car-units] not saved: {e}");
                }
            } else if let Some(set) = user_change(&config, &now_config, now_car) {
                if request.is_some() {
                    // One change at a time: this one waits, against the settings before it.
                    defer = true;
                } else {
                    core.hub.update(|s| {
                        let id = s.car_units.last.as_ref().map_or(0, |l| l.id) + 1;
                        s.car_units.request = Some(CarUnitsRequest {
                            id,
                            at: now_s(),
                            set,
                        });
                    });
                }
            }
        }
        if !std::mem::take(&mut defer) {
            config = now_config;
        }
        car = now_car;
        if let Some(r) = &request {
            let report = state.borrow().telemetry.get("carUnitsWrite").cloned();
            if let Some((ok, why)) = ended(r.id, r.at, report.as_ref(), now_s()) {
                match ok {
                    true => println!("[car-units] change {} confirmed", r.id),
                    false => println!("[car-units] change {} failed: {why}", r.id),
                }
                core.hub.update(|s| {
                    s.car_units = CarUnits {
                        request: None,
                        last: Some(livi_core_proto::state::EvScheduleOutcome { id: r.id, ok, why }),
                    }
                });
            }
        }
        let wait = request
            .as_ref()
            .map(|r| Duration::from_secs((r.at + ANSWER_WITHIN).saturating_sub(now_s())));
        tokio::select! {
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = tokio::time::sleep(wait.unwrap_or(Duration::MAX)), if wait.is_some() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::config_file::defaults;

    fn cfg(speed: SpeedUnit, temperature: TemperatureUnit) -> Config {
        Config {
            speed_unit: speed,
            temperature_unit: temperature,
            ..defaults()
        }
    }

    #[test]
    fn settings_and_car_follow_each_other() {
        use SpeedUnit::{Kmh, Mph};
        use TemperatureUnit::{Celsius, Fahrenheit};
        let none = Reported::default();
        let car = |s, t| Reported {
            speed: s,
            temperature: t,
        };
        // The car reports a change: LIVI's setting follows, unless it already agrees; one
        // reported before and unchanged is not taken again.
        for (before, now, config, want) in [
            (
                none,
                car(Some(Mph), None),
                cfg(Kmh, Celsius),
                Some(json!({"speedUnit": "mph"})),
            ),
            (
                none,
                car(None, Some(Fahrenheit)),
                cfg(Kmh, Celsius),
                Some(json!({"temperatureUnit": "fahrenheit"})),
            ),
            (
                none,
                car(Some(Mph), Some(Fahrenheit)),
                cfg(Mph, Celsius),
                Some(json!({"temperatureUnit": "fahrenheit"})),
            ),
            (none, car(Some(Mph), None), cfg(Mph, Celsius), None),
            (
                car(Some(Mph), None),
                car(Some(Mph), None),
                cfg(Kmh, Celsius),
                None,
            ),
            (none, none, cfg(Kmh, Celsius), None),
        ] {
            assert_eq!(
                follow_car(before, now, &config),
                want,
                "{before:?} -> {now:?}"
            );
        }
        // The user changes a setting: it goes to the car, unless the car reports holding it;
        // nothing for a setting not changed, or with no change at all.
        for (before, config, car, speed, temperature) in [
            (cfg(Kmh, Celsius), cfg(Mph, Celsius), none, Some(Mph), None),
            (
                cfg(Kmh, Celsius),
                cfg(Mph, Fahrenheit),
                none,
                Some(Mph),
                Some(Fahrenheit),
            ),
            (
                cfg(Kmh, Celsius),
                cfg(Kmh, Fahrenheit),
                car(Some(Mph), None),
                None,
                Some(Fahrenheit),
            ),
            (
                cfg(Kmh, Celsius),
                cfg(Mph, Celsius),
                car(Some(Mph), None),
                None,
                None,
            ),
            (cfg(Kmh, Celsius), cfg(Kmh, Celsius), none, None, None),
        ] {
            let got = user_change(&before, &config, car);
            let want = (speed.is_some() || temperature.is_some()).then_some(CarUnitsEdit {
                speed_unit: speed,
                temperature_unit: temperature,
            });
            assert_eq!(got, want, "{before:?} -> {config:?}, car {car:?}");
        }
    }

    #[test]
    fn a_change_ends_by_the_report_or_the_time() {
        let at = 1000;
        for (report, now, want) in [
            (
                json!({"id": 3, "state": "confirmed"}),
                at + 1,
                Some((true, String::new())),
            ),
            (
                json!({"id": 3, "state": "failed", "why": "no"}),
                at + 1,
                Some((false, "no".into())),
            ),
            (json!({"id": 3, "state": "sending"}), at + 1, None),
            (json!({"id": 2, "state": "confirmed"}), at + 1, None),
            (
                Value::Null,
                at + ANSWER_WITHIN,
                Some((false, "the car link did not answer".into())),
            ),
        ] {
            assert_eq!(ended(3, at, Some(&report), now), want, "{report}");
        }
    }
}
