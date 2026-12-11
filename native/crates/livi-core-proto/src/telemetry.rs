// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! What the car and programs outside LIVI push into its telemetry, merged into one snapshot.
//!
//! Push over Socket.IO to `ws://<livi-host>:4000`, event `telemetry:push`, for example
//! `io('ws://livi.local:4000').emit('telemetry:push', { speedKph: 73 })`, or as plain HTTP,
//! `curl -d '{"speedKph":73}' http://livi.local:4000/telemetry`. From a shell LIVI's own core
//! does it, `livi-core telemetry set speedKph=73 gps.lat=53.59`, `livi-core telemetry help`
//! lists the rest.
//!
//! A push may carry any subset of the fields. `gps`, `can`, `climate`, `tirePressure`, `doors`,
//! `seatBelts`, `telltales` and `notification` merge field by field, so `{ gps: { lat: 50 } }`
//! keeps the last `lng`, every other field is replaced whole. LIVI sends the merged snapshot to
//! every client as `telemetry:update`.
//!
//! Where each field goes, ✓ used, · not used, TODO the receiver takes it and LIVI does not send
//! it yet. LIVI holds every field in its store and hands it to every Socket.IO client.
//!
//! | Field                               | LIVI | Android Auto | CarPlay Classic | CarPlay Ultra |
//! |-------------------------------------|------|--------------|-----------------|---------------|
//! | speedKph                            | ✓    | ✓            | TODO            | ✓             |
//! | secondarySpeed                      | ·    | ·            | ·               | ✓             |
//! | rpm                                 | ✓    | ✓            | ·               | ✓             |
//! | gear                                | ✓    | ✓            | ✓               | ✓             |
//! | gearShift, driveMode                | ·    | ·            | ·               | ✓             |
//! | reverse                             | ✓    | ✓ (gear)     | ✓ (gear)        | ✓ (gear)      |
//! | steeringDeg                         | ✓    | ·            | ·               | ·             |
//! | turnSignal                          | ✓    | ✓            | ·               | ✓             |
//! | lights, highBeam, hazards           | ✓    | ✓            | ·               | ✓ (hazards)   |
//! | parkingBrake                        | ✓    | ✓            | ·               | ·             |
//! | ignition, vehicleReady              | ✓    | ·            | ·               | ·             |
//! | drivingRegulation(B)                | ✓    | ·            | ·               | ·             |
//! | door*Open, door*Locked              | ✓    | ·            | ·               | ·             |
//! | trunkOpen, hoodOpen, chargePortOpen | ✓    | ·            | ·               | ·             |
//! | auxBatteryPct                       | ✓    | ·            | ·               | ·             |
//! | cruise*, speedLimiter               | ·    | ·            | ·               | ✓             |
//! | laneKeepAlert, proximityRear*       | ·    | ·            | ·               | ✓             |
//! | nightMode                           | ·    | ✓            | ✓               | ✓             |
//! | mainUiNightMode, mainMapNightMode   | ·    | ·            | ✓               | ✓             |
//! | clusterUiNightMode                  | ·    | ·            | ✓               | ✓             |
//! | clusterMapNightMode                 | ·    | ·            | ✓               | ✓             |
//! | appearanceSetting                   | ·    | ·            | ✓               | ✓             |
//! | darkMode                            | ✓    | ·            | ·               | ·             |
//! | units, temperatureUnit, language    | ·    | ·            | ·               | ✓             |
//! | path                                | ✓    | ·            | ·               | ·             |
//! | key                                 | ✓    | ✓            | ✓               | ✓             |
//! | volume                              | ✓    | ·            | ·               | ✓             |
//! | eqProfile                           | ✓    | ·            | ·               | ·             |
//! | fuelPct                             | ✓    | ✓            | ✓ (warning, %)  | ✓             |
//! | rangeKm                             | ✓    | ✓            | ✓               | ✓             |
//! | rangeClimateOffKm                   | ✓    | ·            | ·               | ·             |
//! | rangeFuelKm, rangeElectricKm        | ✓    | ·            | ✓ (hybrid)      | ✓ (hybrid)    |
//! | fuelRateLph                         | ✓    | ·            | ·               | ·             |
//! | consumption*                        | ✓    | ·            | ·               | ✓             |
//! | batteryCapacityKwh, batteryLevelKwh | ✓    | ✓            | ✓ (electric)    | ✓ (electric)  |
//! | batteryUsableKwh                    | ✓    | ✓            | ·               | ·             |
//! | charging, activeConnector           | ✓    | ·            | ✓ (electric)    | ✓ (electric)  |
//! | chargerReady, chargeTime*Min        | ✓    | ·            | ·               | ·             |
//! | chargePlugged, chargeType           | ✓    | ·            | ·               | ·             |
//! | chargingPowerKw                     | ✓    | ·            | ·               | ·             |
//! | chargeLimit*, rangeAtChargeLimit*  | ✓    | ·            | ·               | ·             |
//! | tripEnergyKwh, efficiencyAvg        | ✓    | ·            | ·               | ·             |
//! | climatePowerW, batteryHeaterW       | ✓    | ·            | ·               | ·             |
//! | preconditionState, preconditionWhy  | ✓    | ·            | ·               | ·             |
//! | batteryConditioning*                | ✓    | ·            | ·               | ·             |
//! | departure1, departure2, offPeak     | ✓    | ·            | ·               | ·             |
//! | scheduledChargingMode, scheduled*   | ✓    | ·            | ·               | ·             |
//! | evScheduleWrites, evScheduleWrite   | ✓    | ·            | ·               | ·             |
//! | acChargingCurrentPct, evChargeWrite*| ✓    | ·            | ·               | ·             |
//! | utilityMode, evUtilityWrites        | ✓    | ·            | ·               | ·             |
//! | carSpeedUnit, carTemperatureUnit    | ✓    | ·            | ·               | ·             |
//! | carUnitWrites, carUnitsWrite        | ✓    | ·            | ·               | ·             |
//! | rangeMaxElectricKm                  | ✓    | ·            | ✓ (electric)    | ✓ (electric)  |
//! | batteryPct, batteryTempC            | ·    | ·            | ·               | ✓             |
//! | chargePort, chargeKw                | ·    | ·            | ·               | ✓             |
//! | power*                              | ·    | ·            | ·               | ✓             |
//! | carType                             | ✓    | ✓            | ✓               | ✓             |
//! | evConnectorTypes                    | ✓    | ✓            | ✓               | ✓             |
//! | evMaxAcPowerKw, evMaxDcPowerKw      | ✓    | ✓            | ✓               | ✓             |
//! | coolantC                            | ✓    | ·            | ·               | ✓             |
//! | iatC, transmissionC                 | ✓    | ·            | ·               | ·             |
//! | oilC                                | ✓    | ·            | ·               | ·             |
//! | ambientC                            | ✓    | ✓            | ✓               | ✓             |
//! | icy                                 | ·    | ·            | ·               | ✓             |
//! | baroKpa                             | ✓    | ✓            | ·               | ·             |
//! | mapKpa, boostKpa, throttlePct       | ✓    | ·            | ·               | ·             |
//! | lambda, afr                         | ✓    | ·            | ·               | ·             |
//! | batteryV                            | ✓    | ·            | ·               | ·             |
//! | ambientLux                          | ✓    | ·            | ·               | ·             |
//! | dimmerPct                           | ✓    | ·            | ·               | ·             |
//! | displayBrightness, displayGamma     | ✓    | ·            | ·               | ·             |
//! | displayContrast, displayColorR/G/B  | ✓    | ·            | ·               | ·             |
//! | odometerKm                          | ✓    | ✓            | ·               | ✓             |
//! | odometerTripKm                      | ✓    | ✓            | ·               | ·             |
//! | drivingStatus                       | ✓    | ✓            | ·               | ·             |
//! | gps                                 | ✓    | ✓            | ✓               | ✓             |
//! | tirePressure                        | ✓    | ✓            | ·               | ✓             |
//! | doors                               | ·    | ✓            | ·               | ✓             |
//! | seatBelts                           | ·    | ·            | ·               | ✓             |
//! | can                                 | ✓    | ·            | ·               | ·             |
//! | gnss                                | ✓    | ·            | ·               | ·             |
//! | climate                             | ✓    | ·            | ·               | ✓             |
//! | steeringWheelHeating, rear*Heating  | ✓    | ·            | ·               | ·             |
//! | climateKey                          | ✓    | ·            | ·               | ·             |
//! | notification                        | ·    | ·            | ·               | ✓             |
//!
//! With `autoSwitchOnReverse` on, `gear` and `reverse` also bring the camera to the front of the
//! main screen while the car reverses.
//!
//! A new field gets its unit in its name and in its doc comment here, its receiver in core
//! (`cp_telemetry.rs` for CarPlay, `aa_telemetry.rs` for Android Auto) and a line above.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::gnss::{GnssInfo, GpsFix};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshot {
    /// Unix milliseconds, LIVI fills it in when a push has none.
    /// Values: e.g. 1795392000000
    pub ts: Option<u64>,
    /// Values: e.g. 73
    pub speed_kph: Option<f64>,
    /// The speedometer also shows the speed in the other unit.
    pub secondary_speed: Option<bool>,
    /// Values: e.g. 2400
    pub rpm: Option<f64>,
    /// A number for a manual gearbox, -1 reverse, 0 neutral. A string for an automatic.
    /// Values: -1 to 10, P, R, N, D, S, M1 to M10
    pub gear: Option<Value>,
    /// Values: `none`, `up`, `down`
    pub gear_shift: Option<String>,
    /// Values: `eco`, `comfort`, `sport`, `individual`
    pub drive_mode: Option<String>,
    /// Negative is left.
    /// Values: e.g. -90
    pub steering_deg: Option<f64>,
    /// Wins over `gear`.
    pub reverse: Option<bool>,
    /// Low beam.
    pub lights: Option<bool>,
    /// Android Auto shows high beam whatever `lights` says.
    pub high_beam: Option<bool>,
    pub hazards: Option<bool>,
    /// Taken as `turn` too, the name it had before.
    pub turn_signal: Option<TurnSignal>,
    pub parking_brake: Option<bool>,
    /// The ignition (IGN1) is on.
    pub ignition: Option<bool>,
    /// The car is READY to drive; for an electric car, its DC-DC runs.
    pub vehicle_ready: Option<bool>,
    /// The car's own lockout of video and the keyboard, as its head unit applies it: true out of
    /// Park. The car decides when, the head unit applies no speed of its own.
    pub driving_regulation: Option<bool>,
    /// The stricter lockout, from Park and the parking brake together.
    pub driving_regulation_b: Option<bool>,
    pub door_driver_open: Option<bool>,
    /// The front passenger's door.
    pub door_passenger_open: Option<bool>,
    pub door_rear_left_open: Option<bool>,
    pub door_rear_right_open: Option<bool>,
    pub door_driver_locked: Option<bool>,
    pub door_passenger_locked: Option<bool>,
    pub door_rear_left_locked: Option<bool>,
    pub door_rear_right_locked: Option<bool>,
    pub trunk_open: Option<bool>,
    pub hood_open: Option<bool>,
    /// The charging flap.
    pub charge_port_open: Option<bool>,
    /// Cruise control: `ready` armed but not holding, `active` holding the speed, `unset` on
    /// without a speed.
    /// Values: `unavailable`, `off`, `ready`, `active`, `unset`
    pub cruise_state: Option<String>,
    /// The speed cruise control holds or the limiter caps.
    /// Values: e.g. 120
    pub cruise_speed_kph: Option<f64>,
    /// The cruise speed is a limit, not a target.
    pub speed_limiter: Option<bool>,
    /// Values: `none`, `left`, `right`
    pub lane_keep_alert: Option<String>,
    /// Values: 0 off, 1 warning, 2 critical
    pub proximity_rear_left: Option<u8>,
    /// Values: 0 off, 1 warning, 2 critical
    pub proximity_rear_right: Option<u8>,
    /// Values: e.g. 90
    pub coolant_c: Option<f64>,
    /// Values: e.g. 100
    pub oil_c: Option<f64>,
    /// Automatic transmission oil.
    /// Values: e.g. 80
    pub transmission_c: Option<f64>,
    /// Intake air.
    /// Values: e.g. 35
    pub iat_c: Option<f64>,
    /// Outside, Android Auto and CarPlay get it too.
    /// Values: e.g. 18
    pub ambient_c: Option<f64>,
    /// Ice on the road.
    pub icy: Option<bool>,
    /// The 12 V battery.
    /// Values: e.g. 12.6, 14.2 with the engine running
    pub battery_v: Option<f64>,
    /// The 12 V battery's charge.
    /// Values: 0 to 100
    pub aux_battery_pct: Option<f64>,
    /// For an electric car the state of charge.
    /// Values: 0 to 100
    pub fuel_pct: Option<f64>,
    /// Values: e.g. 420
    pub range_km: Option<f64>,
    /// The car's range were the climate switched off, `rangeKm` being the range as it runs.
    pub range_climate_off_km: Option<f64>,
    /// Hybrids only, the range on the tank.
    /// Values: e.g. 380
    pub range_fuel_km: Option<f64>,
    /// Hybrids only, the range on the battery.
    /// Values: e.g. 45
    pub range_electric_km: Option<f64>,
    /// Values: e.g. 6.5
    pub fuel_rate_lph: Option<f64>,
    /// Values: e.g. 7.2
    pub consumption_l_per100_km: Option<f64>,
    /// Values: e.g. 6.8
    pub consumption_avg_l_per100_km: Option<f64>,
    /// Gross capacity. With `batteryLevelKwh`, turns on electric routing in Android Auto, whatever
    /// `carType` says.
    /// Values: e.g. 77
    pub battery_capacity_kwh: Option<f64>,
    /// The energy left. CarPlay takes it from `fuelPct` and the capacity when absent, Android
    /// Auto's energy model goes out only with it.
    /// Values: e.g. 52
    pub battery_level_kwh: Option<f64>,
    /// What a full gauge holds, LIVI learns it from `batteryLevelKwh` over `fuelPct` and keeps it
    /// across starts. Android Auto's energy model takes it over `batteryCapacityKwh`.
    pub battery_usable_kwh: Option<f64>,
    /// True while the battery charges.
    pub charging: Option<bool>,
    /// The plug that charges.
    /// Values: EvConnectorType
    pub active_connector: Option<String>,
    /// The on-board charger reports ready.
    pub charger_ready: Option<bool>,
    /// A charging cable is plugged in, charging or not.
    pub charge_plugged: Option<bool>,
    /// `ac` or `dc` while charging; null when not known.
    pub charge_type: Option<String>,
    /// What the car is taking from the charger.
    pub charging_power_kw: Option<f64>,
    /// Until the battery is full at the charging going on.
    pub charge_time_to_full_min: Option<f64>,
    /// The car's estimates to its charge limit, on a fast charger, on AC, and on a DC charger
    /// at the power the driver set.
    pub charge_time_dc_min: Option<f64>,
    pub charge_time_ac_min: Option<f64>,
    pub charge_time_dc_custom_min: Option<f64>,
    /// Where AC and DC charging stop, 0 to 100.
    pub charge_limit_ac_pct: Option<f64>,
    pub charge_limit_dc_pct: Option<f64>,
    /// The AC charging current the car holds: 100, 90 or 60 % of the charger's.
    pub ac_charging_current_pct: Option<f64>,
    /// The range once charged to each limit.
    pub range_at_charge_limit_ac_km: Option<f64>,
    pub range_at_charge_limit_dc_km: Option<f64>,
    /// The battery's energy used on this trip.
    pub trip_energy_kwh: Option<f64>,
    /// Distance per kWh in the cluster's unit (km or mi); the scale is a guess.
    pub efficiency_avg: Option<f64>,
    /// What the climate draws.
    pub climate_power_w: Option<f64>,
    /// What the battery's heater draws.
    pub battery_heater_w: Option<f64>,
    /// What the car integration's battery preconditioning does with `precondition` at GET
    /// /navigation: `running`, `armed` (waiting for a fast charger on the route, or a request) or
    /// `off`. Absent when it doesn't precondition.
    pub precondition_state: Option<String>,
    /// Why preconditioning is not running, in words, such as "the charger is 11 kW, not above 50".
    pub precondition_why: Option<String>,
    /// The car is conditioning its battery, as it reports it.
    pub battery_conditioning: Option<bool>,
    /// The car's own battery conditioning mode, `on` or `off`; null when the car gives none.
    pub battery_conditioning_mode: Option<String>,
    /// Why the car would not condition its battery: 1 the driving range is too short, 2 the
    /// battery is already at its best temperature, 3 a heat-management error; null for none.
    pub battery_conditioning_error: Option<u8>,
    /// The car's departure timers, as it reports them.
    pub departure1: Option<Departure>,
    pub departure2: Option<Departure>,
    /// The car's off-peak charging window.
    pub off_peak: Option<OffPeak>,
    /// `off`, `prioritize_off_peak`, `off_peak_only`, or `code N` for a mode not known.
    pub scheduled_charging_mode: Option<String>,
    /// Climate at departure, while plugged in.
    pub scheduled_climate: Option<bool>,
    pub scheduled_climate_defrost: Option<bool>,
    /// The car's raw code for the climate's temperature at departure; how it maps to degrees is
    /// not known.
    pub scheduled_climate_temp_code: Option<u8>,
    /// The car integration sends `SetEvSchedule` edits (go-micomd's micom-livi
    /// `-ev-schedule-writes`); else the schedules are read only.
    pub ev_schedule_writes: Option<bool>,
    /// How the car integration's last edit went.
    pub ev_schedule_write: Option<EvScheduleWrite>,
    /// The car integration sends `SetEvCharge` changes (go-micomd's micom-livi
    /// `-ev-charge-writes`); else the charge limits and AC current are read only.
    pub ev_charge_writes: Option<bool>,
    /// How the car integration's last charge change went.
    pub ev_charge_write: Option<EvScheduleWrite>,
    /// The car's utility mode is on, as it reports it.
    pub utility_mode: Option<bool>,
    /// The car integration turns utility mode on (`SetEvCharge` `utilityMode`, go-micomd's
    /// micom-livi `-ev-utility-writes`); its outcome is `evChargeWrite`'s.
    pub ev_utility_writes: Option<bool>,
    /// The car's speed and distance unit, as it last reported it (after a change, wherever made).
    /// Values: SpeedUnit
    pub car_speed_unit: Option<crate::config::SpeedUnit>,
    /// The car's temperature unit, as it last reported it.
    /// Values: TemperatureUnit
    pub car_temperature_unit: Option<crate::config::TemperatureUnit>,
    /// The car integration sets the car's units (go-micomd's micom-livi `-usm-unit-writes`):
    /// LIVI's `speedUnit` and `temperatureUnit` then go to the car, and follow what it reports.
    pub car_unit_writes: Option<bool>,
    /// How the car integration's last units change went.
    pub car_units_write: Option<EvScheduleWrite>,
    /// The range on a full battery.
    /// Values: e.g. 450
    pub range_max_electric_km: Option<f64>,
    /// The traction battery's state of charge, apart from `fuelPct` for hybrids.
    /// Values: 0 to 100
    pub battery_pct: Option<f64>,
    /// The traction battery.
    /// Values: e.g. 25
    pub battery_temp_c: Option<f64>,
    /// The side of the charging port.
    /// Values: `none`, `left`, `right`
    pub charge_port: Option<String>,
    /// Values: e.g. 11
    pub charge_kw: Option<f64>,
    /// Electric motor power, negative while it recuperates.
    /// Values: e.g. 45
    pub power_kw: Option<f64>,
    /// The end of the power gauge.
    /// Values: e.g. -100
    pub power_min_kw: Option<f64>,
    /// The end of the power gauge.
    /// Values: e.g. 300
    pub power_max_kw: Option<f64>,
    /// The recuperation the car allows now.
    /// Values: e.g. -60
    pub power_available_min_kw: Option<f64>,
    /// The power the car allows now, lower with a cold battery.
    /// Values: e.g. 250
    pub power_available_max_kw: Option<f64>,
    /// Values: `normal`, `inactive`, `eco`, `boostUnavailable`, `boostAvailable`, `boost`
    pub power_state: Option<String>,
    /// Written into the settings when it differs.
    /// Values: CarType
    pub car_type: Option<String>,
    /// Written into the settings when they differ.
    /// Values: EvConnectorType
    pub ev_connector_types: Option<Vec<String>>,
    /// The fastest AC charging the car takes, written into the settings when it differs.
    /// Values: e.g. 11
    pub ev_max_ac_power_kw: Option<f64>,
    /// The fastest DC charging the car takes, written into the settings when it differs.
    /// Values: e.g. 150
    pub ev_max_dc_power_kw: Option<f64>,
    /// Manifold absolute pressure.
    /// Values: e.g. 35 idling, 200 boosted
    pub map_kpa: Option<f64>,
    /// Android Auto also gets it on its environment channel.
    /// Values: e.g. 101.3
    pub baro_kpa: Option<f64>,
    /// Values: e.g. 80, 0 is ambient
    pub boost_kpa: Option<f64>,
    /// Throttle position.
    /// Values: 0 to 100
    pub throttle_pct: Option<f64>,
    /// 1.0 is stoichiometric.
    /// Values: e.g. 0.98
    pub lambda: Option<f64>,
    /// Air to fuel ratio.
    /// Values: e.g. 14.7
    pub afr: Option<f64>,
    /// Android Auto gets it in steps of 0.1 km.
    /// Values: e.g. 123456.7
    pub odometer_km: Option<f64>,
    /// Values: e.g. 312.4
    pub odometer_trip_km: Option<f64>,
    /// Android Auto's driving restrictions as they are.
    /// Values: bits 1 no video, 2 no keyboard, 4 no voice, 8 no setup, 16 short text
    pub driving_status: Option<u32>,
    /// Values: e.g. 20000 by day, 5 at night
    pub ambient_lux: Option<f64>,
    /// The dimmer of the panel lights.
    /// Values: 0 to 100
    pub dimmer_pct: Option<f64>,
    /// Values: 0 to 1
    pub display_brightness: Option<f64>,
    /// Values: 0.5 to 1.5, 1 is unchanged
    pub display_gamma: Option<f64>,
    /// Values: 0.5 to 1.5, 1 is unchanged
    pub display_contrast: Option<f64>,
    /// Values: 0.5 to 1.5, 1 is unchanged
    pub display_color_r: Option<f64>,
    /// Values: 0.5 to 1.5, 1 is unchanged
    pub display_color_g: Option<f64>,
    /// Values: 0.5 to 1.5, 1 is unchanged
    pub display_color_b: Option<f64>,
    /// Day or night for Android Auto and CarPlay, LIVI's own look follows `darkMode`. It sets the
    /// four below at once, those of them in the same push apply after it. LIVI's appearance
    /// setting at Day or Night sets it too. Any of the five turns that setting to Auto.
    pub night_mode: Option<bool>,
    /// Day or night for the UI on the main screen. Each of the four is saved as the setting of the
    /// same name and the phone starts with it. A map is never darker than its UI: a UI takes its
    /// map along, a dark map darkens its UI, and only a dark UI keeps a light map.
    pub main_ui_night_mode: Option<bool>,
    /// The map on the main screen, sent to the phone as its night mode.
    pub main_map_night_mode: Option<bool>,
    /// The UI on the cluster.
    pub cluster_ui_night_mode: Option<bool>,
    /// The map on the cluster.
    pub cluster_map_night_mode: Option<bool>,
    /// How carplay treats the four above, saved as the setting of the same name, `user` when never
    /// set.
    /// Values: AppearanceSetting
    pub appearance_setting: Option<String>,
    /// LIVI's own look, dark or light. A push sets the Dark Mode setting, a change of that
    /// setting shows up here.
    pub dark_mode: Option<bool>,
    /// The units of the CarPlay Ultra dashboard, imperial until set.
    /// Values: `metric`, `imperial`
    pub units: Option<String>,
    /// Values: `c`, `f`
    pub temperature_unit: Option<String>,
    /// The language of the CarPlay Ultra dashboard, English until set.
    /// Values: e.g. `de`
    pub language: Option<String>,
    /// A page such as `/media` or `/settings/devices`, LIVI's main screen opens it once each time
    /// it changes. A path that names no page is ignored. `/projection` brings the projection to the
    /// front on every push, and what follows asks the running CarPlay or Android Auto session to
    /// show that app: for CarPlay it is a `requestUI` URL (`/projection/maps`,
    /// `/projection/mobilephone`, `/projection/comgooglemaps://?daddr=…`), for Android Auto the
    /// known categories (maps, nowplaying, radio, mobilephone) map to its hard keys.
    /// Values: e.g. `/media`, `/settings/devices`, `/projection/maps`
    pub path: Option<String>,
    /// The name of a key binding such as `zoomIn`, `zoomOut`, `next` or `home`, pressed once on
    /// every push as if its key were pressed, bound to a key or not.
    /// Values: e.g. `down`, all names under Keys
    pub key: Option<String>,
    /// The head unit's level. It sets `huVolume`, which drives the amplifier and, while
    /// linked, the system mixer.
    /// Values: 0 to 1
    pub volume: Option<f64>,
    /// The EQ profile to use, by its name in the EQ settings. An empty name turns the EQ off, a
    /// name no profile has is ignored. It sets `eqProfile`.
    pub eq_profile: Option<String>,
    /// Send the whole fix every time or only what the sensor delivers.
    pub gps: Option<GpsFix>,
    /// Only LIVI's own receiver sends it, a push replaces it whole.
    /// Values: e.g. `{"connected": true, "fixQuality": "gps", "fixMode": "3d", "satellitesUsed": 9}`
    pub gnss: Option<GnssInfo>,
    pub tire_pressure: Option<TirePressure>,
    pub doors: Option<Doors>,
    pub seat_belts: Option<SeatBelts>,
    pub telltales: Option<Telltales>,
    pub dash_test: Option<bool>,
    /// No receiver uses it, it is for tooling and diagnostics.
    pub can: Option<CanFrame>,
    pub climate: Option<Climate>,
    /// 0 is off; the levels above it are not known.
    pub steering_wheel_heating: Option<u8>,
    /// 0 (off) to 3, as the front seats' in `climate`.
    pub rear_left_seat_heating: Option<u8>,
    pub rear_right_seat_heating: Option<u8>,
    /// The dashboard's climate key is held.
    pub climate_key: Option<bool>,
    pub notification: Option<Notification>,
}

/// Null where the car has not said, or says it has none.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Departure {
    pub on: Option<bool>,
    pub hour: Option<u8>,
    /// Whole tens.
    pub minute: Option<u8>,
    /// Monday first.
    pub days: Vec<Option<bool>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OffPeak {
    pub start_hour: Option<u8>,
    pub start_minute: Option<u8>,
    pub end_hour: Option<u8>,
    pub end_minute: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvScheduleWrite {
    /// The `evSchedule` (or `evCharge`) request's id.
    pub id: u64,
    /// `sending`, then `confirmed` (the car reported it back) or `failed`.
    pub state: String,
    pub why: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnSignal {
    None,
    Left,
    Right,
}

/// A sensor may push one wheel at a time.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TirePressure {
    /// Values: e.g. 240
    pub front_left_kpa: Option<f64>,
    /// Values: e.g. 240
    pub front_right_kpa: Option<f64>,
    /// Values: e.g. 240
    pub rear_left_kpa: Option<f64>,
    /// Values: e.g. 240
    pub rear_right_kpa: Option<f64>,
}

/// A sensor may push one closure at a time, a car without rear doors leaves them out.
/// Values: `true` open, `false` closed
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Doors {
    pub front_left: Option<bool>,
    pub front_right: Option<bool>,
    pub rear_left: Option<bool>,
    pub rear_right: Option<bool>,
    pub hood: Option<bool>,
    pub trunk: Option<bool>,
}

/// A seat the car does not know about is left out.
/// Values: `true` buckled, `false` an occupied seat without its belt
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeatBelts {
    pub front_left: Option<bool>,
    pub front_right: Option<bool>,
    pub rear_left: Option<bool>,
    pub rear_center: Option<bool>,
    pub rear_right: Option<bool>,
}

/// Values: `true` lit, `false` off
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Telltales {
    pub brake: Option<bool>,
    pub seat_belt: Option<bool>,
    pub airbag: Option<bool>,
    pub side_airbag: Option<bool>,
    pub oil_pressure: Option<bool>,
    pub coolant: Option<bool>,
    pub charging: Option<bool>,
    pub abs: Option<bool>,
    pub esc: Option<bool>,
    pub tyre_pressure: Option<bool>,
    pub engine: Option<bool>,
    pub brake_wear: Option<bool>,
    pub preheat: Option<bool>,
    pub choke: Option<bool>,
    pub rear_fog: Option<bool>,
    pub passenger_airbag_off: Option<bool>,
    pub windscreen_defrost: Option<bool>,
    pub rear_defrost: Option<bool>,
    pub position: Option<bool>,
    pub parking_lamps: Option<bool>,
    pub front_fog: Option<bool>,
    pub auto_high_beam: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CanFrame {
    /// Values: e.g. 1001
    pub id: u32,
    /// Values: e.g. [0, 255, 18, 4]
    pub data: Vec<u8>,
    /// Values: e.g. 0
    pub bus: Option<u8>,
}

/// The car's climate as CarPlay shows it. Without a running session an outside source keeps it
/// current, a new session starts from it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Climate {
    /// Who set it last: `carplay` the phone, `external` a push that names no source, `saved` the
    /// last run, `default` LIVI's start values. Anything but `carplay` reaches the phone.
    /// Values: source of last change: `carplay`, `external`, `saved`, `default`
    pub source: Option<String>,
    pub on: Option<bool>,
    pub auto: Option<bool>,
    pub ac: Option<bool>,
    pub max_ac: Option<bool>,
    pub max_defrost: Option<bool>,
    pub recirculation: Option<bool>,
    /// The passenger side follows the driver's temperature.
    pub zones_synced: Option<bool>,
    /// The ends show as LO and HI.
    /// Values: 16 to 28 in steps of 0.5
    pub driver_target_c: Option<f64>,
    /// Values: 16 to 28 in steps of 0.5
    pub passenger_target_c: Option<f64>,
    /// Measured by the car.
    /// Values: e.g. 21.5
    pub driver_cabin_c: Option<f64>,
    /// Values: e.g. 21.5
    pub passenger_cabin_c: Option<f64>,
    /// 0 is off.
    /// Values: 0 to 7
    pub fan_level: Option<u8>,
    pub fan_auto: Option<bool>,
    /// Values: 0 or 1
    pub front_window_heating: Option<u8>,
    /// Values: 0 or 1
    pub rear_window_heating: Option<u8>,
    pub vent_upper: Option<bool>,
    pub vent_middle: Option<bool>,
    pub vent_lower: Option<bool>,
    /// AUTO picks the vents.
    pub vents_auto: Option<bool>,
    /// Values: 0 (off) to 3
    pub driver_seat_heating: Option<u8>,
    /// Values: 0 to 2
    pub passenger_seat_heating: Option<u8>,
}

/// A CarPlay notification. It lands in the notification center, and with
/// a matching theme installed also in the dashboard.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Notification {
    /// Values: e.g. Ice warning
    pub title: Option<String>,
    /// Values: e.g. Outside 2 °C
    pub text: Option<String>,
    /// An SF Symbol such as `snowflake`, or the name of a PNG in `~/.config/LIVI/carplay-images`
    /// such as `livi`. A PNG shows only once the phone fetched the folder, from the next CarPlay
    /// start and in practice only with a theme, else just SF Symbols work.
    /// Values: e.g. `snowflake`
    pub symbol: Option<String>,
    /// True shows it, false closes it.
    pub open: Option<bool>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn fields_keep_the_names_producers_send() {
        let snapshot = TelemetrySnapshot {
            consumption_l_per100_km: Some(6.5),
            iat_c: Some(30.0),
            range_climate_off_km: Some(251.0),
            turn_signal: Some(TurnSignal::Left),
            can: Some(CanFrame {
                id: 1,
                data: vec![2],
                bus: None,
            }),
            tire_pressure: Some(TirePressure {
                rear_left_kpa: Some(230.0),
                ..Default::default()
            }),
            doors: Some(Doors {
                rear_left: Some(true),
                ..Default::default()
            }),
            seat_belts: Some(SeatBelts {
                rear_center: Some(false),
                ..Default::default()
            }),
            climate: Some(Climate {
                driver_target_c: Some(21.5),
                ..Default::default()
            }),
            dash_test: Some(true),
            driving_regulation_b: Some(true),
            door_passenger_open: Some(true),
            door_rear_left_locked: Some(false),
            charge_port_open: Some(true),
            aux_battery_pct: Some(87.0),
            charge_time_dc_custom_min: Some(42.0),
            charge_plugged: Some(true),
            charge_type: Some("ac".into()),
            charging_power_kw: Some(7.2),
            range_at_charge_limit_ac_km: Some(410.0),
            climate_power_w: Some(1400.0),
            rear_right_seat_heating: Some(2),
            precondition_state: Some("armed".into()),
            precondition_why: Some("no route".into()),
            battery_conditioning: Some(true),
            battery_conditioning_mode: Some("on".into()),
            battery_conditioning_error: Some(2),
            departure1: Some(Departure {
                on: Some(true),
                hour: Some(7),
                minute: Some(30),
                days: vec![Some(true), None],
            }),
            off_peak: Some(OffPeak {
                start_hour: Some(22),
                ..Default::default()
            }),
            scheduled_charging_mode: Some("off_peak_only".into()),
            scheduled_climate_temp_code: Some(20),
            ev_schedule_writes: Some(true),
            ac_charging_current_pct: Some(90.0),
            ev_charge_writes: Some(true),
            utility_mode: Some(true),
            ev_utility_writes: Some(true),
            car_speed_unit: Some(crate::config::SpeedUnit::Mph),
            car_temperature_unit: Some(crate::config::TemperatureUnit::Fahrenheit),
            car_unit_writes: Some(true),
            car_units_write: Some(EvScheduleWrite {
                id: 2,
                state: "confirmed".into(),
                why: None,
            }),
            ev_charge_write: Some(EvScheduleWrite {
                id: 4,
                state: "failed".into(),
                why: Some("the on-board charger is not ready".into()),
            }),
            ev_schedule_write: Some(EvScheduleWrite {
                id: 3,
                state: "confirmed".into(),
                why: None,
            }),
            telltales: Some(Telltales {
                passenger_airbag_off: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let named = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(named["consumptionLPer100Km"], 6.5);
        assert_eq!(named["iatC"], 30.0);
        assert_eq!(named["rangeClimateOffKm"], 251.0);
        assert_eq!(named["turnSignal"], "left");
        assert_eq!(named["tirePressure"]["rearLeftKpa"], 230.0);
        assert_eq!(named["doors"]["rearLeft"], true);
        assert_eq!(named["seatBelts"]["rearCenter"], false);
        assert_eq!(
            (&named["can"]["id"], &named["can"]["data"]),
            (&json!(1), &json!([2]))
        );
        assert_eq!(named["climate"]["driverTargetC"], 21.5);
        assert_eq!(named["telltales"]["passengerAirbagOff"], true);
        assert_eq!(named["dashTest"], true);
        // micom-livi's names (go-micomd cmd/micom-livi).
        for (name, want) in [
            ("drivingRegulationB", json!(true)),
            ("doorPassengerOpen", json!(true)),
            ("doorRearLeftLocked", json!(false)),
            ("chargePortOpen", json!(true)),
            ("auxBatteryPct", json!(87.0)),
            ("chargeTimeDcCustomMin", json!(42.0)),
            ("chargePlugged", json!(true)),
            ("chargeType", json!("ac")),
            ("chargingPowerKw", json!(7.2)),
            ("rangeAtChargeLimitAcKm", json!(410.0)),
            ("climatePowerW", json!(1400.0)),
            ("rearRightSeatHeating", json!(2)),
            ("preconditionState", json!("armed")),
            ("preconditionWhy", json!("no route")),
            ("batteryConditioning", json!(true)),
            ("batteryConditioningMode", json!("on")),
            ("batteryConditioningError", json!(2)),
            (
                "departure1",
                json!({ "on": true, "hour": 7, "minute": 30, "days": [true, null] }),
            ),
            (
                "offPeak",
                json!({ "startHour": 22, "startMinute": null, "endHour": null, "endMinute": null }),
            ),
            ("scheduledChargingMode", json!("off_peak_only")),
            ("scheduledClimateTempCode", json!(20)),
            ("evScheduleWrites", json!(true)),
            ("acChargingCurrentPct", json!(90.0)),
            ("evChargeWrites", json!(true)),
            ("utilityMode", json!(true)),
            ("evUtilityWrites", json!(true)),
            ("carSpeedUnit", json!("mph")),
            ("carTemperatureUnit", json!("fahrenheit")),
            ("carUnitWrites", json!(true)),
            (
                "carUnitsWrite",
                json!({ "id": 2, "state": "confirmed", "why": null }),
            ),
            (
                "evChargeWrite",
                json!({ "id": 4, "state": "failed", "why": "the on-board charger is not ready" }),
            ),
            (
                "evScheduleWrite",
                json!({ "id": 3, "state": "confirmed", "why": null }),
            ),
        ] {
            assert_eq!(named[name], want, "{name}");
        }
        let unknown = serde_json::from_value::<Climate>(json!({ "seatCooling": 1 }));
        assert!(
            unknown.is_err(),
            "a climate key the contract does not name is refused"
        );
    }
}
