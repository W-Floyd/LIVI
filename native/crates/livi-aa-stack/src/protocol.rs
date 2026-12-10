// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use tokio::sync::watch;
use tokio::time::Instant;

use livi_aa_proto::{
    AuthCompleteNotification, BluetoothPairingRequest, BluetoothPairingResponse,
    ChannelOpenResponse, KeyBindingResponse, MediaConfigResponse, MediaConfigStatus,
    MediaSetupRequest, MessageStatus, PhoneStatusNotification, PingRequest, SensorRequest,
    SensorResponse, SensorType, UiConfig, UpdateUiConfigRequest, VideoFocusMode,
    VideoFocusNotification, WifiAccessPointType, WifiCredentialsResponse,
    WifiCredentialsSecurityMode,
};
use livi_wifi::Security;

use crate::channels::audio::{AudioChannel, AudioChannelEvent, AudioChannelType};
use crate::channels::input::{self, TouchPointer};
use crate::channels::media_info::{
    MediaInfoChannel, MediaInfoEvent, MediaPlaybackMetadata, MediaPlaybackStatus,
};
use crate::channels::mic::{MicChannel, MicEvent};
use crate::channels::navigation::{NavigationChannel, NavigationEvent};
use crate::channels::video::{VideoChannel, VideoChannelEvent};
use crate::channels::{Emit, Frame};
use crate::codec::{check_nested, decode, encode};
use crate::config::{AaConfig, Area, Geometry, Insets};
use crate::control::{ControlChannel, ControlEvent, ControlOut};
use crate::discovery::{self, VideoCodec};
use crate::log::{debug, detail, trace};
use crate::sensors::{self, Sensor};
use crate::wire::decode_start;
use livi_aa_proto::consts::{
    bluetooth_msg, ch, ctrl_msg, frame_flags, input_msg, media_msg, phone_msg, sensor_msg, wifi_msg,
};

const PING_INTERVAL: Duration = Duration::from_millis(1500);
const PING_TIMEOUT: Duration = Duration::from_millis(5000);
const WATCHDOG: Duration = Duration::from_secs(30);
const KEYFRAME_FOLLOW_UP: Duration = Duration::from_millis(60);
const SHUTDOWN_ACK: Duration = Duration::from_secs(1);
// The phone answers an UpdateUiConfigRequest at once when it takes it.
const UI_AREA_REPLY: Duration = Duration::from_millis(1500);
// Quick page flips keep the phone's encoder running: it restarts on a keyframe.
const HIDDEN_GRACE: Duration = Duration::from_millis(1500);

pub const BYEBYE_USER_SELECTION: u8 = 1;
pub const BYEBYE_POWER_DOWN: u8 = 7;

const OK: i32 = MessageStatus::Success as i32;

fn focus(mode: VideoFocusMode) -> Vec<u8> {
    encode(&VideoFocusNotification {
        mode: Some(mode as i32),
        unsolicited: None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Init,
    Auth,
    ServiceDiscovery,
    ChannelSetup,
    Running,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timer {
    Watchdog,
    MainKeyframe,
    ClusterKeyframe,
    ShutdownTimeout,
    UiAreaReply(u32),
    VideoHidden(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneCall {
    pub state: CallState,
    pub duration_s: u32,
    pub number: Option<String>,
    pub caller_id: Option<String>,
    pub number_type: Option<String>,
    pub thumbnail: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    Unknown,
    InCall,
    OnHold,
    Inactive,
    Incoming,
    Conferenced,
    Muted,
}

impl CallState {
    fn of(raw: i32) -> Self {
        match raw {
            1 => Self::InCall,
            2 => Self::OnHold,
            3 => Self::Inactive,
            4 => Self::Incoming,
            5 => Self::Conferenced,
            6 => Self::Muted,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Connected,
    Disconnected(String),
    Error(String),
    VideoCodec(VideoCodec),
    ClusterVideoCodec(VideoCodec),
    AudioSetup {
        channel: AudioChannelType,
        sample_rate: u32,
        channels: u32,
    },
    Audio {
        channel: AudioChannelType,
        sample_rate: u32,
        channels: u32,
        active: bool,
    },
    MicStart,
    MicStop,
    VoiceSession(bool),
    AudioFocus(u8),
    HostUiRequested,
    DeviceInfo {
        name: String,
        model: String,
        instance_id: String,
        ip: String,
    },
    Battery {
        ip: String,
        level: Option<u32>,
        critical: bool,
        time_remaining_s: Option<u32>,
    },
    Signal {
        ip: String,
        strength: u32,
    },
    Calls {
        ip: String,
        calls: Vec<PhoneCall>,
    },
    VideoFocusProjected,
    ClusterVideoFocusProjected,
    VideoStarted,
    ClusterVideoStarted,
    MediaMetadata(MediaPlaybackMetadata),
    MediaStatus(MediaPlaybackStatus),
    Navigation(NavigationEvent),
    /// The area of the projection screen the phone lays its UI out for; `None` once it did not
    /// take one, for the rest of the session.
    UiArea(Option<Area>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Send(Frame),
    Control(Value),
    End,
    Destroy,
    Event(SessionEvent),
    Ping(Option<Duration>),
    After(Duration, Timer),
    ShutdownDone,
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_WALL: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn credentials_security(security: Security) -> WifiCredentialsSecurityMode {
    match security {
        Security::Wpa2 => WifiCredentialsSecurityMode::Wpa2Personal,
        Security::Wpa2Wpa3 | Security::Wpa3 => WifiCredentialsSecurityMode::Wpa2Wpa3Personal,
    }
}

fn wall_ms() -> u64 {
    #[cfg(test)]
    if let Some(ms) = TEST_WALL.with(std::cell::Cell::get) {
        return ms;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn state_name(s: State) -> &'static str {
    match s {
        State::Init => "INIT",
        State::Auth => "AUTH",
        State::ServiceDiscovery => "SERVICE_DISCOVERY",
        State::ChannelSetup => "CHANNEL_SETUP",
        State::Running => "RUNNING",
        State::Closed => "CLOSED",
    }
}

fn is_frame_channel(c: u8) -> bool {
    matches!(
        c,
        ch::VIDEO
            | ch::CLUSTER_VIDEO
            | ch::MEDIA_AUDIO
            | ch::SPEECH_AUDIO
            | ch::SYSTEM_AUDIO
            | ch::TELEPHONY_AUDIO
            | ch::INPUT
            | ch::MIC_INPUT
            | ch::SENSOR
    )
}

/// The runtime projection area (UpdateUiConfigRequest's content insets).
#[derive(Debug, Default)]
struct UiArea {
    wanted: Option<Area>,
    /// The content insets the phone lays out for; `None`: the discovery's.
    applied: Option<Insets>,
    reported: Option<Area>,
    pending: Option<(u32, Area, Insets)>,
    seq: u32,
    off: bool,
}

fn insets_of(d: &livi_aa_proto::DisplayInsets) -> Insets {
    Insets {
        top: d.top.unwrap_or(0),
        bottom: d.bottom.unwrap_or(0),
        left: d.left.unwrap_or(0),
        right: d.right.unwrap_or(0),
    }
}

fn is_ping_pong(c: u8, msg_id: u16) -> bool {
    c == ch::CONTROL && (msg_id == ctrl_msg::PING_REQUEST || msg_id == ctrl_msg::PING_RESPONSE)
}

pub struct Session {
    config: watch::Receiver<AaConfig>,
    advertised: Option<AaConfig>,
    peer: String,
    state: State,
    disconnected: bool,
    link_ready: bool,
    mic_socket: Option<String>,
    last_pong: Instant,
    ping_running: bool,
    ping_interval: Duration,
    ping_timeout: Duration,
    control: ControlChannel,
    video: VideoChannel,
    cluster: VideoChannel,
    audio: Vec<AudioChannel>,
    mic: MicChannel,
    media: MediaInfoChannel,
    nav: NavigationChannel,
    video_codecs: Vec<VideoCodec>,
    video_codec: Option<VideoCodec>,
    phone_codec_logged: bool,
    cluster_codecs: Vec<VideoCodec>,
    cluster_codec: Option<VideoCodec>,
    main_frame_seen: bool,
    cluster_focus_pending: bool,
    cluster_stream_wanted: bool,
    shutdowns_waiting: u32,
    latest: HashMap<i32, Vec<u8>>,
    ui_area: UiArea,
    video_focus: VideoFocus,
}

/// The main picture shown or not, and the focus the phone has from us: NATIVE stops its
/// encoder while nothing shows the picture.
#[derive(Debug)]
struct VideoFocus {
    shown: bool,
    native: bool,
    seq: u32,
}

impl Session {
    pub fn new(config: watch::Receiver<AaConfig>, peer: &str) -> (Self, Vec<Out>) {
        let telephony = config
            .borrow()
            .telephony_audio
            .then_some(ch::TELEPHONY_AUDIO);
        let session = Self {
            config,
            advertised: None,
            peer: peer.to_string(),
            state: State::Init,
            disconnected: false,
            link_ready: false,
            mic_socket: None,
            last_pong: Instant::now(),
            ping_running: false,
            ping_interval: PING_INTERVAL,
            ping_timeout: PING_TIMEOUT,
            control: ControlChannel,
            video: VideoChannel::new(ch::VIDEO),
            cluster: VideoChannel::new(ch::CLUSTER_VIDEO),
            audio: [ch::MEDIA_AUDIO, ch::SPEECH_AUDIO, ch::SYSTEM_AUDIO]
                .into_iter()
                .chain(telephony)
                .map(AudioChannel::new)
                .collect(),
            mic: MicChannel::new(ch::MIC_INPUT),
            media: MediaInfoChannel,
            nav: NavigationChannel,
            video_codecs: Vec::new(),
            video_codec: None,
            phone_codec_logged: false,
            cluster_codecs: Vec::new(),
            cluster_codec: None,
            main_frame_seen: false,
            cluster_focus_pending: false,
            cluster_stream_wanted: true,
            shutdowns_waiting: 0,
            latest: HashMap::new(),
            ui_area: UiArea::default(),
            video_focus: VideoFocus {
                shown: true,
                native: false,
                seq: 0,
            },
        };
        (session, vec![Out::After(WATCHDOG, Timer::Watchdog)])
    }

    #[cfg(test)]
    pub fn state(&self) -> State {
        self.state
    }

    pub fn mic_socket_path(&self) -> Option<&str> {
        self.mic_socket.as_deref()
    }

    pub fn mic_format(&self) -> (u32, u32) {
        self.mic.format()
    }

    pub fn config(&self) -> AaConfig {
        self.advertised
            .clone()
            .unwrap_or_else(|| self.config.borrow().clone())
    }

    pub fn peer(&self) -> String {
        let raw = self.peer.as_str();
        let raw = match raw.get(..7) {
            Some(prefix) if prefix.eq_ignore_ascii_case("::ffff:") => &raw[7..],
            _ => raw,
        };
        raw.split('%').next().unwrap_or("").to_string()
    }

    fn send(&self, out: &mut Vec<Out>, frame: Frame) {
        let encrypted = frame.flags & frame_flags::ENCRYPTED != 0;
        if self.state == State::Closed || (encrypted && self.state < State::Auth) {
            return;
        }
        out.push(Out::Send(frame));
    }

    fn send_to(
        &self,
        out: &mut Vec<Out>,
        c: u8,
        flags: u8,
        msg_id: u16,
        payload: impl Into<Vec<u8>>,
    ) {
        self.send(out, Frame::new(c, flags, msg_id, payload));
    }

    fn event(&self, out: &mut Vec<Out>, event: SessionEvent) {
        out.push(Out::Event(event));
    }

    fn transition(&mut self, out: &mut Vec<Out>, next: State, reason: &str) {
        self.state = next;
        if next == State::Closed {
            self.stop_ping(out);
            if !self.disconnected {
                self.disconnected = true;
                out.push(Out::Event(SessionEvent::Disconnected(reason.to_string())));
            }
        }
    }

    fn stop_ping(&mut self, out: &mut Vec<Out>) {
        if self.ping_running {
            self.ping_running = false;
            out.push(Out::Ping(None));
        }
    }

    pub fn close(&mut self, reason: &str) -> Vec<Out> {
        let mut out = vec![Out::Destroy];
        if self.state != State::Closed {
            self.transition(&mut out, State::Closed, reason);
        }
        out
    }

    pub fn on_link_closed(&mut self, error: Option<String>) -> Vec<Out> {
        let mut out = Vec::new();
        match error {
            Some(e) => {
                self.event(&mut out, SessionEvent::Error(e.clone()));
                self.transition(&mut out, State::Closed, &e);
            }
            None => self.transition(&mut out, State::Closed, "socket closed"),
        }
        out
    }

    pub fn on_link_control(&mut self, c: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        match c.get("type").and_then(Value::as_str) {
            Some("ready") => {
                self.link_ready = true;
                self.mic_socket = c.get("mic").and_then(Value::as_str).map(str::to_string);
                let ms = |k: &str| {
                    c["ping"][k]
                        .as_u64()
                        .filter(|v| *v > 0)
                        .map(Duration::from_millis)
                };
                if let (Some(interval), Some(timeout)) = (ms("interval"), ms("timeout")) {
                    self.ping_interval = interval;
                    self.ping_timeout = timeout.max(interval);
                }
                self.on_link_ready(&mut out);
            }
            Some("first-frame") => {
                let channel = c.get("ch").and_then(Value::as_f64);
                if channel == Some(f64::from(ch::VIDEO)) {
                    if !self.main_frame_seen {
                        self.main_frame_seen = true;
                        if self.cluster_focus_pending {
                            self.request_cluster_stream(&mut out);
                        }
                    }
                    self.event(&mut out, SessionEvent::VideoStarted);
                } else if channel == Some(f64::from(ch::CLUSTER_VIDEO)) {
                    self.event(&mut out, SessionEvent::ClusterVideoStarted);
                }
            }
            Some("eof") => {
                self.stop_ping(&mut out);
                if self.state != State::Running {
                    out.push(Out::End);
                }
            }
            Some("closed") => {
                let reason = c
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("helper closed");
                self.transition(&mut out, State::Closed, reason);
            }
            _ => {}
        }
        out
    }

    fn on_link_ready(&mut self, out: &mut Vec<Out>) {
        if !self.link_ready || self.state >= State::Auth {
            return;
        }
        self.transition(out, State::Auth, "");
        let auth = encode(&AuthCompleteNotification { status: OK });
        if debug() {
            println!(
                "[Session] AUTH_COMPLETE proto bytes: {}",
                crate::log::hex(&auth)
            );
        }
        self.send_to(
            out,
            ch::CONTROL,
            frame_flags::PLAINTEXT,
            ctrl_msg::AUTH_COMPLETE,
            auth,
        );
        self.transition(out, State::ServiceDiscovery, "");
        if debug() {
            println!("[Session] AUTH_COMPLETE sent, waiting for SERVICE_DISCOVERY_REQUEST");
        }
    }

    pub fn on_message(&mut self, c: u8, msg_id: u16, payload: &[u8]) -> Vec<Out> {
        let mut out = Vec::new();
        self.last_pong = Instant::now();
        if debug() && (trace() || (!is_frame_channel(c) && !is_ping_pong(c, msg_id))) {
            println!(
                "[Session] MSG ch={c} msgId=0x{msg_id:04x} len={} state={}",
                payload.len(),
                state_name(self.state)
            );
        }

        if c == ch::CONTROL {
            let emitted = self.control.handle_message(msg_id, payload);
            self.on_control(&mut out, emitted);
            return out;
        }
        if msg_id == ctrl_msg::CHANNEL_OPEN_REQUEST {
            if debug() {
                println!("[Session] CHANNEL_OPEN_REQUEST ch={c}, responding OK");
            }
            let resp = encode(&ChannelOpenResponse { status: OK });
            self.send_to(
                &mut out,
                c,
                frame_flags::ENC_CONTROL,
                ctrl_msg::CHANNEL_OPEN_RESPONSE,
                resp,
            );
            return out;
        }
        if c == ch::VIDEO && msg_id == media_msg::UPDATE_UI_CONFIG_REPLY {
            self.on_ui_config_reply(&mut out, payload);
            return out;
        }
        if c == ch::VIDEO || c == ch::CLUSTER_VIDEO {
            if msg_id == media_msg::SETUP {
                self.on_av_setup_request(&mut out, c, payload);
            } else {
                self.on_video_message(&mut out, c, msg_id, payload);
            }
            return out;
        }
        if msg_id != media_msg::SETUP
            && let Some(i) = self.audio.iter().position(|a| a.channel_id() == c)
        {
            let channel = self.audio[i].channel_type();
            let active = match self.audio[i].handle_message(msg_id, payload) {
                Some(AudioChannelEvent::Start) => true,
                Some(AudioChannelEvent::Stop) => false,
                _ => return out,
            };
            let (sample_rate, channels) = self.audio[i].format();
            if channel == AudioChannelType::Telephony {
                let state = if active { "starts" } else { "stops" };
                println!("[Session] call audio over Android Auto {state}");
            }
            self.event(
                &mut out,
                SessionEvent::Audio {
                    channel,
                    sample_rate,
                    channels,
                    active,
                },
            );
            return out;
        }
        match c {
            ch::SENSOR => {
                if msg_id == sensor_msg::REQUEST {
                    self.on_sensor_start_request(&mut out, payload);
                } else if debug() {
                    println!("[Session] sensor ch={c} msgId=0x{msg_id:04x} (unhandled)");
                }
                return out;
            }
            ch::MEDIA_INFO => {
                match self.media.handle_message(msg_id, payload) {
                    Some(MediaInfoEvent::Metadata(m)) => {
                        self.event(&mut out, SessionEvent::MediaMetadata(m));
                    }
                    Some(MediaInfoEvent::Status(s)) => {
                        self.event(&mut out, SessionEvent::MediaStatus(s));
                    }
                    None => {}
                }
                return out;
            }
            ch::PHONE_STATUS => {
                if msg_id == phone_msg::STATUS {
                    self.on_phone_status(&mut out, payload);
                }
                return out;
            }
            ch::NAVIGATION => {
                if let Some(e) = self.nav.handle_message(msg_id, payload) {
                    self.event(&mut out, SessionEvent::Navigation(e));
                }
                return out;
            }
            ch::BLUETOOTH => {
                if msg_id == bluetooth_msg::PAIRING_REQUEST {
                    match decode::<BluetoothPairingRequest>(payload, &[1, 2]) {
                        Ok(req) => detail!(
                            "[Session] BT pairing request from {} -> already paired",
                            req.phone_address
                        ),
                        Err(e) => {
                            if debug() {
                                eprintln!("[Session] BT pairing request parse error: {e}");
                            }
                        }
                    }
                    let resp = encode(&BluetoothPairingResponse {
                        status: OK,
                        already_paired: true,
                    });
                    self.send_to(
                        &mut out,
                        ch::BLUETOOTH,
                        frame_flags::ENC_SIGNAL,
                        bluetooth_msg::PAIRING_RESPONSE,
                        resp,
                    );
                }
                return out;
            }
            ch::MIC_INPUT => {
                if msg_id == media_msg::SETUP {
                    self.on_av_setup_request(&mut out, c, payload);
                } else {
                    let emitted = self.mic.handle_message(msg_id, payload);
                    self.on_mic(&mut out, emitted);
                }
                return out;
            }
            ch::WIFI => {
                if msg_id == wifi_msg::CREDENTIALS_REQUEST {
                    if debug() {
                        println!("[Session] WifiCredentialsRequest received, sending credentials");
                    }
                    self.on_wifi_credentials_request(&mut out);
                } else if debug() {
                    println!("[Session] wifi ch={c} msgId=0x{msg_id:04x} (unhandled)");
                }
                return out;
            }
            _ => {}
        }
        if msg_id == media_msg::SETUP {
            self.on_av_setup_request(&mut out, c, payload);
            return out;
        }
        if msg_id == media_msg::START {
            if debug() {
                let start = decode_start(payload);
                let label = if self.audio.iter().any(|a| a.channel_id() == c) {
                    "audio".to_string()
                } else {
                    format!("ch{c}")
                };
                detail!(
                    "[Session] {label} START ch={c} sessionId={} configIdx={}, stream starting",
                    start.map_or(-1, |s| i64::from(s.session_id)),
                    start.and_then(|s| s.config_index).map_or(-1, i64::from)
                );
            }
            return out;
        }
        if (c == ch::INPUT || c == ch::CLUSTER_INPUT) && msg_id == input_msg::KEY_BINDING_REQUEST {
            if debug() {
                println!(
                    "[Session] ch={c} KeyBindingRequest (len={}), replying status=OK",
                    payload.len()
                );
            }
            let resp = encode(&KeyBindingResponse { status: OK });
            self.send_to(
                &mut out,
                c,
                frame_flags::ENC_SIGNAL,
                input_msg::KEY_BINDING_RESPONSE,
                resp,
            );
            return out;
        }
        if debug() {
            println!("[Session] unhandled ch={c} msgId=0x{msg_id:04x}");
        }
        out
    }

    fn on_video_message(&mut self, out: &mut Vec<Out>, c: u8, msg_id: u16, payload: &[u8]) {
        let cluster = c == ch::CLUSTER_VIDEO;
        let channel = if cluster {
            &mut self.cluster
        } else {
            &mut self.video
        };
        let (answer, event) = channel.handle_message(msg_id, payload);
        if let Some(frame) = answer {
            self.send(out, frame);
            if !cluster {
                self.video_focus.native = false;
                self.arm_hidden(out);
            }
        }
        match (event, cluster) {
            (Some(VideoChannelEvent::HostUiRequested), false) => {
                self.event(out, SessionEvent::HostUiRequested);
            }
            (Some(VideoChannelEvent::VideoFocusProjected), false) => {
                self.event(out, SessionEvent::VideoFocusProjected);
            }
            (Some(VideoChannelEvent::VideoFocusProjected), true) => {
                self.event(out, SessionEvent::ClusterVideoFocusProjected);
            }
            _ => {}
        }
    }

    fn on_mic(&mut self, out: &mut Vec<Out>, emitted: Vec<Emit<MicEvent>>) {
        for e in emitted {
            match e {
                Emit::Send(frame) => self.send(out, frame),
                Emit::Event(MicEvent::Start) => self.event(out, SessionEvent::MicStart),
                Emit::Event(MicEvent::Stop) => self.event(out, SessionEvent::MicStop),
            }
        }
    }

    fn on_control(&mut self, out: &mut Vec<Out>, emitted: Vec<ControlOut>) {
        for e in emitted {
            match e {
                Emit::Send(mut frame)
                    if frame.msg_id == ctrl_msg::PING_RESPONSE && self.state < State::Auth =>
                {
                    frame.flags = frame_flags::PLAINTEXT;
                    self.send(out, frame);
                }
                Emit::Send(frame) => self.send(out, frame),
                Emit::Event(event) => self.on_control_event(out, event),
            }
        }
    }

    fn on_control_event(&mut self, out: &mut Vec<Out>, event: ControlEvent) {
        match event {
            ControlEvent::ServiceDiscoveryRequest(req) => {
                if debug() {
                    println!(
                        "[Session] Phone: {} / {}",
                        req.head_unit_label.as_deref().unwrap_or("?"),
                        req.phone_make_and_model.as_deref().unwrap_or("?")
                    );
                }
                let name = req.head_unit_label.clone().unwrap_or_default();
                let model = req.phone_make_and_model.clone().unwrap_or_default();
                let instance_id = req
                    .mobile_device_identity
                    .as_ref()
                    .and_then(|p| p.mobile_device_id.clone())
                    .unwrap_or_default();
                if !name.is_empty() || !model.is_empty() || !instance_id.is_empty() {
                    let ip = self.peer();
                    self.event(
                        out,
                        SessionEvent::DeviceInfo {
                            name,
                            model,
                            instance_id,
                            ip,
                        },
                    );
                }
                let cfg = self.config.borrow().clone();
                if !cfg.summary.is_empty() {
                    println!("[AaSession] {}", cfg.summary);
                }
                let sdr = discovery::build(&cfg);
                self.advertised = Some(cfg);
                self.video_codecs = sdr.video_codecs;
                self.cluster_codecs = sdr.cluster_codecs;
                self.phone_codec_logged = false;
                self.send_to(
                    out,
                    ch::CONTROL,
                    frame_flags::ENC_SIGNAL,
                    ctrl_msg::SERVICE_DISCOVERY_RESPONSE,
                    sdr.buf,
                );
                self.last_pong = Instant::now();
                self.send_ping(out);
                if !self.ping_running {
                    self.ping_running = true;
                    out.push(Out::Ping(Some(self.ping_interval)));
                }
                if debug() {
                    println!(
                        "[Session] SDR + Ping sent ({}ms interval)",
                        self.ping_interval.as_millis()
                    );
                }
                self.transition(out, State::ChannelSetup, "");
                if debug() {
                    println!(
                        "[Session] Channel setup, waiting for phone CHANNEL_OPEN_REQUEST on each service channel"
                    );
                }
            }
            ControlEvent::ChannelOpenRequest(_) => {
                let frame = self.control.channel_open_response(OK);
                self.send(out, frame);
            }
            ControlEvent::Ping(_) => {}
            ControlEvent::Pong => self.last_pong = Instant::now(),
            ControlEvent::AudioFocusRequest(t) => self.event(out, SessionEvent::AudioFocus(t)),
            ControlEvent::Battery {
                level,
                critical,
                time_remaining_s,
            } => {
                let ip = self.peer();
                self.event(
                    out,
                    SessionEvent::Battery {
                        ip,
                        level,
                        critical,
                        time_remaining_s,
                    },
                );
            }
            ControlEvent::Shutdown(reason) => {
                if debug() {
                    println!("[Session] Phone shutdown, reason={reason}");
                }
                self.transition(
                    out,
                    State::Closed,
                    &format!("phone shutdown reason={reason}"),
                );
            }
            ControlEvent::ShutdownComplete => {
                let waiting = std::mem::take(&mut self.shutdowns_waiting);
                for _ in 0..waiting {
                    self.finish_shutdown(out, "acked by phone (ByeByeResponse)");
                }
            }
            ControlEvent::VoiceSession(active) => {
                self.event(out, SessionEvent::VoiceSession(active));
            }
        }
    }

    fn send_ping(&mut self, out: &mut Vec<Out>) {
        let ping = encode(&PingRequest {
            timestamp_ns: (wall_ms() * 1_000_000) as i64,
            requests_bug_report: None,
            payload: None,
        });
        self.send_to(
            out,
            ch::CONTROL,
            frame_flags::ENC_SIGNAL,
            ctrl_msg::PING_REQUEST,
            ping,
        );
    }

    pub fn on_ping_tick(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        if self.state >= State::Closed {
            return out;
        }
        if self.last_pong.elapsed() > self.ping_timeout {
            println!(
                "[Session] PING timeout ({}ms without PING_RESPONSE), closing session",
                self.ping_timeout.as_millis()
            );
            self.transition(&mut out, State::Closed, "ping timeout");
            out.push(Out::Destroy);
            return out;
        }
        self.send_ping(&mut out);
        out
    }

    pub fn on_timer(&mut self, timer: Timer) -> Vec<Out> {
        let mut out = Vec::new();
        match timer {
            Timer::Watchdog => {
                if self.state >= State::Running {
                    return out;
                }
                eprintln!(
                    "[Session] pre-RUNNING watchdog fired: stuck in state {} after 30s, aborting",
                    state_name(self.state)
                );
                self.event(
                    &mut out,
                    SessionEvent::Error(
                        "session stalled in pre-RUNNING state, phone-side AA service likely zombie"
                            .into(),
                    ),
                );
                out.extend(self.close("pre-RUNNING watchdog"));
            }
            Timer::MainKeyframe => {
                if self.state == State::Running && !self.video_focus.native {
                    self.send_to(
                        &mut out,
                        ch::VIDEO,
                        frame_flags::ENC_SIGNAL,
                        media_msg::VIDEO_FOCUS_NOTIFICATION,
                        focus(VideoFocusMode::Projected),
                    );
                }
            }
            Timer::ClusterKeyframe => {
                if self.state == State::Running && self.cluster_stream_wanted {
                    self.send_to(
                        &mut out,
                        ch::CLUSTER_VIDEO,
                        frame_flags::ENC_SIGNAL,
                        media_msg::VIDEO_FOCUS_NOTIFICATION,
                        focus(VideoFocusMode::Projected),
                    );
                }
            }
            Timer::ShutdownTimeout => {
                if self.shutdowns_waiting > 0 {
                    self.shutdowns_waiting -= 1;
                    self.finish_shutdown(&mut out, "fallback timeout (no ByeByeResponse)");
                }
            }
            Timer::VideoHidden(seq) => {
                if seq != self.video_focus.seq || self.video_focus.shown {
                    return out;
                }
                if self.state != State::Running {
                    self.arm_hidden(&mut out);
                    return out;
                }
                if !self.video_focus.native {
                    self.video_focus.native = true;
                    println!("[AaSession] video focus -> native (not shown)");
                    let frame = self.video.indication(VideoFocusMode::Native, true);
                    self.send(&mut out, frame);
                }
            }
            Timer::UiAreaReply(seq) => {
                if self.ui_area.pending.is_some_and(|(s, ..)| s == seq) {
                    self.ui_area_off(
                        &mut out,
                        &format!("no reply in {}ms", UI_AREA_REPLY.as_millis()),
                    );
                }
            }
        }
        out
    }

    /// Asks the phone to lay its UI out for `area` of the projection screen, without a
    /// reconnect. The latest ask wins; one is in flight at a time.
    pub fn set_ui_area(&mut self, area: Area) -> Vec<Out> {
        let mut out = Vec::new();
        self.ui_area.wanted = Some(area);
        self.send_ui_area(&mut out);
        out
    }

    fn ui_config(&self, content: Insets) -> UiConfig {
        let cfg = self.config();
        let content = discovery::display_insets(content);
        UiConfig {
            margins: Some(discovery::display_insets(Geometry::main(&cfg).inset)),
            content_insets: Some(content),
            stable_content_insets: Some(content),
            ..Default::default()
        }
    }

    fn send_ui_area(&mut self, out: &mut Vec<Out>) {
        let u = &self.ui_area;
        if self.state != State::Running || u.off || u.pending.is_some() {
            return;
        }
        let Some(area) = u.wanted else {
            return;
        };
        let cfg = self.config();
        let insets = Geometry::main(&cfg).content_insets(
            (cfg.display_width, cfg.display_height),
            area,
            cfg.main_safe_area,
        );
        if insets == u.applied.unwrap_or(cfg.main_safe_area) {
            if u.reported != Some(area) {
                self.ui_area.reported = Some(area);
                self.event(out, SessionEvent::UiArea(Some(area)));
            }
            return;
        }
        self.ui_area.seq += 1;
        let seq = self.ui_area.seq;
        self.ui_area.pending = Some((seq, area, insets));
        let req = encode(&UpdateUiConfigRequest {
            ui_config: Some(self.ui_config(insets)),
        });
        self.send_to(
            out,
            ch::VIDEO,
            frame_flags::ENC_SIGNAL,
            media_msg::UPDATE_UI_CONFIG_REQUEST,
            req,
        );
        out.push(Out::After(UI_AREA_REPLY, Timer::UiAreaReply(seq)));
        println!("[Session] UpdateUiConfigRequest: area {area:?}, content insets {insets:?}");
    }

    // The phone sends its UI config back in the request's own shape (0x800A).
    fn on_ui_config_reply(&mut self, out: &mut Vec<Out>, payload: &[u8]) {
        let Some((_, area, insets)) = self.ui_area.pending else {
            detail!("[Session] UpdateUiConfig reply with nothing asked, ignored");
            return;
        };
        let got = match decode::<UpdateUiConfigRequest>(payload, &[]) {
            Ok(r) => r
                .ui_config
                .and_then(|c| c.content_insets)
                .map(|i| insets_of(&i)),
            Err(e) => {
                self.ui_area_off(out, &format!("unreadable reply ({e})"));
                return;
            }
        };
        if let Some(got) = got.filter(|g| *g != insets) {
            self.ui_area_off(out, &format!("phone answered content insets {got:?}"));
            return;
        }
        println!("[Session] phone took the projection area {area:?}");
        self.ui_area.pending = None;
        self.ui_area.applied = Some(insets);
        self.ui_area.reported = Some(area);
        self.event(out, SessionEvent::UiArea(Some(area)));
        self.send_ui_area(out);
    }

    /// The phone did not take an area: the stream stays laid out for the whole screen, and the
    /// shell letterboxes it, until the session ends.
    fn ui_area_off(&mut self, out: &mut Vec<Out>, why: &str) {
        println!(
            "[Session] projection area off for this session ({why}): the phone lays out for the whole screen"
        );
        let u = &mut self.ui_area;
        u.off = true;
        u.pending = None;
        u.applied = None;
        u.reported = None;
        // In case it took one silently.
        let safe = self.config().main_safe_area;
        let req = encode(&UpdateUiConfigRequest {
            ui_config: Some(self.ui_config(safe)),
        });
        self.send_to(
            out,
            ch::VIDEO,
            frame_flags::ENC_SIGNAL,
            media_msg::UPDATE_UI_CONFIG_REQUEST,
            req,
        );
        self.event(out, SessionEvent::UiArea(None));
    }

    fn on_av_setup_request(&mut self, out: &mut Vec<Out>, c: u8, payload: &[u8]) {
        let codec = match decode::<MediaSetupRequest>(payload, &[1]) {
            Ok(req) => req.codec_type,
            Err(e) => {
                eprintln!("[Session] AVSetupRequest ch={c} unreadable ({e}), dropped");
                return;
            }
        };
        if debug() {
            println!("[Session] AVSetupRequest ch={c} codec={codec}");
        }
        if let Some(i) = self.audio.iter().position(|a| a.channel_id() == c) {
            let (rate, count) = if c == ch::MEDIA_AUDIO {
                (48000, 2)
            } else {
                (16000, 1)
            };
            let channel = self.audio[i].channel_type();
            if let AudioChannelEvent::Setup {
                sample_rate,
                channels,
                ..
            } = self.audio[i].handle_setup_request(codec, rate, count)
            {
                self.event(
                    out,
                    SessionEvent::AudioSetup {
                        channel,
                        sample_rate,
                        channels,
                    },
                );
            }
        } else if c == ch::MIC_INPUT {
            self.mic.handle_setup_request(codec, 16000, 1);
        }

        let mut config_index = 0;
        if c == ch::VIDEO {
            let want = VideoCodec::of_media_codec(codec);
            if let Some(i) = self.video_codecs.iter().position(|v| *v == want) {
                config_index = i as u32;
            }
            if self.video_codec != Some(want) {
                self.video_codec = Some(want);
                self.event(out, SessionEvent::VideoCodec(want));
                if debug() {
                    println!(
                        "[Session] video codec selected: {} (configIdx={config_index})",
                        want.name()
                    );
                }
            }
            if !self.phone_codec_logged {
                self.phone_codec_logged = true;
                let offered: Vec<_> = self.video_codecs.iter().map(|v| v.name()).collect();
                println!(
                    "[Session] phone picked video codec: {} (offered: {})",
                    want.name().to_uppercase(),
                    offered.join(", ")
                );
            }
        } else if c == ch::CLUSTER_VIDEO {
            let want = VideoCodec::of_media_codec(codec);
            if let Some(i) = self.cluster_codecs.iter().position(|v| *v == want) {
                config_index = i as u32;
            }
            if self.cluster_codec != Some(want) {
                self.cluster_codec = Some(want);
                self.event(out, SessionEvent::ClusterVideoCodec(want));
                if debug() {
                    println!(
                        "[Session] cluster codec selected: {} (configIdx={config_index})",
                        want.name()
                    );
                }
            }
        }
        let resp = encode(&MediaConfigResponse {
            status: MediaConfigStatus::Ready as i32,
            max_unacked_frames: Some(1),
            configuration_indices: vec![config_index],
        });
        self.send_to(out, c, frame_flags::ENC_SIGNAL, media_msg::CONFIG, resp);
        if debug() {
            println!("[Session] MediaConfigResponse ch={c} status=READY sent");
        }

        if c == ch::VIDEO {
            self.send_to(
                out,
                ch::VIDEO,
                frame_flags::ENC_SIGNAL,
                media_msg::VIDEO_FOCUS_NOTIFICATION,
                focus(VideoFocusMode::Projected),
            );
            self.transition(out, State::Running, "");
            self.video_focus.native = false;
            self.arm_hidden(out);
            self.event(out, SessionEvent::Connected);
            self.send_ui_area(out);
        } else if c == ch::CLUSTER_VIDEO {
            self.request_cluster_stream(out);
        }
    }

    fn on_sensor_start_request(&mut self, out: &mut Vec<Out>, payload: &[u8]) {
        let sensor_type = decode::<SensorRequest>(payload, &[]).map_or(0, |r| r.sensor_type);
        if debug() {
            println!("[Session] SensorStartRequest type={sensor_type}");
        }
        let resp = encode(&SensorResponse { status: OK });
        self.send_to(
            out,
            ch::SENSOR,
            frame_flags::ENC_SIGNAL,
            sensor_msg::RESPONSE,
            resp,
        );
        // The phone subscribes whenever it likes, often after core replayed the car's state.
        // A forced appearance wins over the car's.
        let forced = (sensor_type == SensorType::NightMode as i32)
            .then(|| self.config.borrow().initial_night_mode)
            .flatten()
            .and_then(|night| sensors::batch(&Sensor::NightMode(night)));
        let batch = forced.or_else(|| self.latest.get(&sensor_type).cloned());
        if let Some(batch) = batch.or_else(|| self.fallback(sensor_type)) {
            self.send_to(
                out,
                ch::SENSOR,
                frame_flags::ENC_SIGNAL,
                sensor_msg::BATCH,
                batch,
            );
            if debug() {
                println!("[Session] SensorBatch type={sensor_type} sent on subscription");
            }
        }
    }

    fn fallback(&self, sensor_type: i32) -> Option<Vec<u8>> {
        if sensor_type == SensorType::DrivingStatusData as i32 {
            sensors::batch(&Sensor::DrivingStatus(0))
        } else if sensor_type == SensorType::NightMode as i32 {
            let night = self.config.borrow().initial_night_mode == Some(true);
            sensors::batch(&Sensor::NightMode(night))
        } else {
            None
        }
    }

    fn on_phone_status(&mut self, out: &mut Vec<Out>, payload: &[u8]) {
        let status = check_nested(payload, 1, &[1, 2])
            .and_then(|()| decode::<PhoneStatusNotification>(payload, &[]));
        let ps = match status {
            Ok(ps) => ps,
            Err(e) => {
                if debug() {
                    eprintln!("[Session] phone-status parse error: {e}");
                }
                return;
            }
        };
        let ip = self.peer();
        if let Some(strength) = ps.signal_strength {
            self.event(
                out,
                SessionEvent::Signal {
                    ip: ip.clone(),
                    strength,
                },
            );
        }
        let calls = ps
            .calls
            .into_iter()
            .map(|c| PhoneCall {
                state: CallState::of(c.state),
                duration_s: c.duration_seconds,
                number: c.caller_number,
                caller_id: c.caller_display_name,
                number_type: c.caller_number_label,
                thumbnail: c.caller_photo_png,
            })
            .collect();
        self.event(out, SessionEvent::Calls { ip, calls });
    }

    fn on_wifi_credentials_request(&mut self, out: &mut Vec<Out>) {
        let (ssid, pass, security) = {
            let cfg = self.config.borrow();
            (
                cfg.wifi_ssid.clone(),
                cfg.wifi_password.clone(),
                cfg.wifi_security,
            )
        };
        if ssid.is_empty() && debug() {
            eprintln!(
                "[Session] WifiCredentialsRequest: no wifiSsid configured, sending empty response"
            );
        }
        let resp = encode(&WifiCredentialsResponse {
            password: (!pass.is_empty()).then_some(pass),
            security_mode: Some(credentials_security(security) as i32),
            ssid: (!ssid.is_empty()).then(|| ssid.clone()),
            access_point_type: Some(WifiAccessPointType::Static as i32),
        });
        if debug() {
            println!(
                "[Session] WifiCredentialsResponse: ssid=\"{ssid}\" security={security} type=STATIC"
            );
        }
        self.send_to(
            out,
            ch::WIFI,
            frame_flags::ENC_SIGNAL,
            wifi_msg::CREDENTIALS_RESPONSE,
            resp,
        );
    }

    fn ts_micros(&self) -> u64 {
        wall_ms() * 1000
    }

    pub fn send_touch(
        &mut self,
        action: u32,
        pointers: &[TouchPointer],
        action_index: u32,
    ) -> Vec<Out> {
        let mut out = Vec::new();
        if self.state != State::Running {
            return out;
        }
        if let Some(frame) = input::touch(self.ts_micros(), action, pointers, action_index) {
            self.send(&mut out, frame);
        }
        out
    }

    pub fn send_button(&mut self, codes: &[u32], down: bool) -> Vec<Out> {
        let mut out = Vec::new();
        if self.state != State::Running {
            return out;
        }
        if let Some(frame) = input::button(self.ts_micros(), codes, down, false) {
            self.send(&mut out, frame);
        }
        out
    }

    pub fn send_rotary(&mut self, direction: i64) -> Vec<Out> {
        let mut out = Vec::new();
        if self.state != State::Running {
            return out;
        }
        let frame = input::rotary(self.ts_micros(), direction);
        self.send(&mut out, frame);
        out
    }

    pub fn send_sensor(&mut self, sensor: &Sensor) -> Vec<Out> {
        let mut out = Vec::new();
        let Some(batch) = sensors::batch(sensor) else {
            return out;
        };
        self.latest
            .insert(sensors::sensor_type(sensor) as i32, batch.clone());
        if self.state != State::Running {
            return out;
        }
        self.send_to(
            &mut out,
            ch::SENSOR,
            frame_flags::ENC_SIGNAL,
            sensor_msg::BATCH,
            batch,
        );
        if debug() {
            println!("[Session] SensorBatch {sensor:?}");
        }
        out
    }

    pub fn request_video_focus(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        if self.state != State::Running {
            return out;
        }
        self.send_to(
            &mut out,
            ch::VIDEO,
            frame_flags::ENC_SIGNAL,
            media_msg::VIDEO_FOCUS_REQUEST,
            [0x10, 0x01, 0x18, 0x00],
        );
        if debug() {
            println!("[Session] main video focus request (PROJECTED) sent");
        }
        out
    }

    /// Whether anything shows the main picture: hidden for `HIDDEN_GRACE`, the phone gets
    /// NATIVE and stops encoding; shown, PROJECTED at once, and it resumes on a keyframe.
    pub fn set_video_shown(&mut self, shown: bool) -> Vec<Out> {
        let mut out = Vec::new();
        if self.video_focus.shown == shown {
            return out;
        }
        self.video_focus.shown = shown;
        self.video_focus.seq = self.video_focus.seq.wrapping_add(1);
        if !shown {
            self.arm_hidden(&mut out);
        } else if self.video_focus.native {
            self.video_focus.native = false;
            println!("[AaSession] video focus -> projected (shown)");
            let frame = self.video.indication(VideoFocusMode::Projected, true);
            self.send(&mut out, frame);
        }
        out
    }

    /// The latest arming wins: the grace runs from the last PROJECTED the phone got.
    fn arm_hidden(&mut self, out: &mut Vec<Out>) {
        if !self.video_focus.shown && self.state < State::Closed {
            self.video_focus.seq = self.video_focus.seq.wrapping_add(1);
            out.push(Out::After(
                HIDDEN_GRACE,
                Timer::VideoHidden(self.video_focus.seq),
            ));
        }
    }

    pub fn request_main_keyframe(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        // Under NATIVE the phone sends nothing; PROJECTED on showing brings the keyframe.
        if self.state != State::Running || self.video_focus.native {
            return out;
        }
        self.send_to(
            &mut out,
            ch::VIDEO,
            frame_flags::ENC_SIGNAL,
            media_msg::VIDEO_FOCUS_NOTIFICATION,
            focus(VideoFocusMode::Native),
        );
        out.push(Out::After(KEYFRAME_FOLLOW_UP, Timer::MainKeyframe));
        out
    }

    pub fn request_cluster_keyframe(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        self.request_cluster_stream(&mut out);
        out
    }

    pub fn force_cluster_keyframe(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        if self.state != State::Running || !self.cluster_stream_wanted {
            return out;
        }
        self.send_to(
            &mut out,
            ch::CLUSTER_VIDEO,
            frame_flags::ENC_SIGNAL,
            media_msg::VIDEO_FOCUS_NOTIFICATION,
            focus(VideoFocusMode::Native),
        );
        out.push(Out::After(KEYFRAME_FOLLOW_UP, Timer::ClusterKeyframe));
        out
    }

    pub fn set_cluster_stream_active(&mut self, active: bool) -> Vec<Out> {
        let mut out = Vec::new();
        if self.cluster_stream_wanted == active {
            return out;
        }
        self.cluster_stream_wanted = active;
        if active {
            self.request_cluster_stream(&mut out);
        } else {
            self.cluster_focus_pending = false;
            if self.state == State::Running {
                self.send_to(
                    &mut out,
                    ch::CLUSTER_VIDEO,
                    frame_flags::ENC_SIGNAL,
                    media_msg::VIDEO_FOCUS_NOTIFICATION,
                    focus(VideoFocusMode::Native),
                );
                if debug() {
                    println!("[Session] cluster video focus indication (NATIVE) sent");
                }
            }
        }
        out
    }

    fn request_cluster_stream(&mut self, out: &mut Vec<Out>) {
        if !self.cluster_stream_wanted {
            return;
        }
        if self.state != State::Running || !self.main_frame_seen {
            self.cluster_focus_pending = true;
            if debug() {
                println!("[Session] cluster stream request held until first main frame");
            }
            return;
        }
        self.cluster_focus_pending = false;
        self.send_to(
            out,
            ch::CLUSTER_VIDEO,
            frame_flags::ENC_SIGNAL,
            media_msg::VIDEO_FOCUS_NOTIFICATION,
            focus(VideoFocusMode::Projected),
        );
        if debug() {
            println!("[Session] cluster video focus indication (PROJECTED) sent");
        }
    }

    pub fn request_shutdown(&mut self, reason: u8) -> Vec<Out> {
        let mut out = Vec::new();
        if self.state >= State::Closed {
            out.push(Out::ShutdownDone);
            return out;
        }
        if debug() {
            println!("[Session] requesting shutdown reason={reason}");
        }
        self.send_to(
            &mut out,
            ch::CONTROL,
            frame_flags::ENC_SIGNAL,
            ctrl_msg::BYEBYE_REQUEST,
            [0x08, reason],
        );
        self.shutdowns_waiting += 1;
        out.push(Out::After(SHUTDOWN_ACK, Timer::ShutdownTimeout));
        out
    }

    fn finish_shutdown(&mut self, out: &mut Vec<Out>, how: &str) {
        println!("[Session] shutdown {how}");
        self.transition(out, State::Closed, "hu-initiated shutdown");
        out.push(Out::End);
        out.push(Out::ShutdownDone);
    }

    pub fn send_media_sink(&self, fields: Map<String, Value>) -> Vec<Out> {
        let mut sink = Map::new();
        sink.insert("type".into(), Value::String("sink".into()));
        sink.extend(fields);
        vec![Out::Control(Value::Object(sink))]
    }

    pub fn geometry(&self) -> Geometry {
        Geometry::main(&self.config())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use prost::Message;

    use super::*;
    use livi_aa_proto::{MediaCodecType, ServiceDiscoveryResponse};

    use crate::wire::field_varint;

    pub(crate) fn frames(out: &[Out]) -> Vec<Frame> {
        out.iter()
            .filter_map(|o| match o {
                Out::Send(f) => Some(f.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn events(out: &[Out]) -> Vec<SessionEvent> {
        out.iter()
            .filter_map(|o| match o {
                Out::Event(e) => Some(e.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn session(cfg: AaConfig) -> (Session, watch::Sender<AaConfig>) {
        let (tx, rx) = watch::channel(cfg);
        let (s, out) = Session::new(rx, "::ffff:10.0.0.5%wlan0");
        assert_eq!(out, [Out::After(WATCHDOG, Timer::Watchdog)]);
        TEST_WALL.with(|w| w.set(Some(1_700_000_000_000)));
        (s, tx)
    }

    pub(crate) fn running(cfg: AaConfig) -> (Session, watch::Sender<AaConfig>) {
        let (mut s, tx) = session(cfg);
        s.on_link_control(&serde_json::json!({ "type": "ready", "mic": "/tmp/m.sock" }));
        s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
        s.on_message(ch::VIDEO, media_msg::SETUP, &[0x08, 0x03]);
        assert_eq!(s.state(), State::Running);
        (s, tx)
    }

    #[test]
    fn ready_sends_auth_and_discovery_runs_the_pings() {
        let (mut s, _tx) = session(AaConfig::default());
        assert!(
            s.send_touch(0, &[TouchPointer { x: 1, y: 1, id: 0 }], 0)
                .is_empty()
        );
        let out = s.on_link_control(&serde_json::json!({ "type": "ready", "mic": "/tmp/m.sock" }));
        assert_eq!(
            frames(&out),
            [Frame::new(
                ch::CONTROL,
                frame_flags::PLAINTEXT,
                ctrl_msg::AUTH_COMPLETE,
                [0x08, 0x00]
            )]
        );
        assert_eq!(s.state(), State::ServiceDiscovery);
        assert_eq!(s.mic_socket_path(), Some("/tmp/m.sock"));
        assert!(
            s.on_link_control(&serde_json::json!({ "type": "ready" }))
                .is_empty()
        );
        assert_eq!(s.mic_socket_path(), None);

        let sdr_req = [
            0x22, 0x01, b'P', 0x2a, 0x01, b'B', 0x32, 0x03, 0x0a, 0x01, b'I',
        ];
        let out = s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &sdr_req);
        assert_eq!(
            events(&out),
            [SessionEvent::DeviceInfo {
                name: "P".into(),
                model: "B".into(),
                instance_id: "I".into(),
                ip: "10.0.0.5".into()
            }]
        );
        let sent = frames(&out);
        assert_eq!(sent[0].msg_id, ctrl_msg::SERVICE_DISCOVERY_RESPONSE);
        assert_eq!(sent[1].msg_id, ctrl_msg::PING_REQUEST);
        assert_eq!(sent[1].flags, frame_flags::ENC_SIGNAL);
        assert_eq!(sent[1].payload, field_varint(1, 1_700_000_000_000_000_000));
        assert!(out.contains(&Out::Ping(Some(PING_INTERVAL))));
        assert_eq!(s.state(), State::ChannelSetup);
        assert!(frames(&s.on_ping_tick())[0].msg_id == ctrl_msg::PING_REQUEST);
    }

    #[test]
    fn key_bindings_are_answered_on_the_asking_channel() {
        let (mut s, _tx) = running(AaConfig::default());
        for c in [ch::INPUT, ch::CLUSTER_INPUT] {
            let out = s.on_message(c, input_msg::KEY_BINDING_REQUEST, &[]);
            assert_eq!(
                frames(&out),
                [Frame::new(
                    c,
                    frame_flags::ENC_SIGNAL,
                    input_msg::KEY_BINDING_RESPONSE,
                    [0x08, 0x00]
                )]
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_phone_sets_the_ping_pace() {
        let (mut s, _tx) = session(AaConfig::default());
        let ready =
            serde_json::json!({ "type": "ready", "ping": { "interval": 1000, "timeout": 8000 } });
        s.on_link_control(&ready);
        let out = s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
        assert!(out.contains(&Out::Ping(Some(Duration::from_millis(1000)))));
        tokio::time::advance(Duration::from_millis(7000)).await;
        assert_eq!(frames(&s.on_ping_tick())[0].msg_id, ctrl_msg::PING_REQUEST);
        tokio::time::advance(Duration::from_millis(1500)).await;
        assert!(s.on_ping_tick().contains(&Out::Destroy));
    }

    #[test]
    fn call_audio_rides_the_session_only_with_the_switch() {
        let telephony = |active| SessionEvent::Audio {
            channel: AudioChannelType::Telephony,
            sample_rate: 16000,
            channels: 1,
            active,
        };
        let (mut s, _tx) = running(AaConfig {
            telephony_audio: true,
            ..Default::default()
        });
        let out = s.on_message(ch::TELEPHONY_AUDIO, media_msg::SETUP, &[0x08, 0x01]);
        assert!(events(&out).contains(&SessionEvent::AudioSetup {
            channel: AudioChannelType::Telephony,
            sample_rate: 16000,
            channels: 1
        }));
        let out = s.on_message(ch::TELEPHONY_AUDIO, media_msg::START, &[0x08, 0x01]);
        assert!(events(&out).contains(&telephony(true)));
        let out = s.on_message(ch::TELEPHONY_AUDIO, media_msg::STOP, &[]);
        assert!(events(&out).contains(&telephony(false)));

        let (mut off, _tx) = running(AaConfig::default());
        let out = off.on_message(ch::TELEPHONY_AUDIO, media_msg::SETUP, &[0x08, 0x01]);
        assert!(events(&out).is_empty());
    }

    #[test]
    fn the_projection_area_goes_to_the_phone_live() {
        let cfg = AaConfig {
            video_width: Some(1920),
            video_height: Some(1080),
            display_width: 1920,
            display_height: 720,
            ..Default::default()
        };
        let slot = Area {
            x: 680,
            y: 80,
            width: 1240,
            height: 640,
        };
        let full = Area {
            x: 0,
            y: 0,
            width: 1920,
            height: 720,
        };
        let asked = |out: &[Out]| {
            frames(out)
                .into_iter()
                .filter(|f| f.ch == ch::VIDEO && f.msg_id == media_msg::UPDATE_UI_CONFIG_REQUEST)
                .map(|f| {
                    let c = UpdateUiConfigRequest::decode(f.payload.as_slice())
                        .unwrap()
                        .ui_config
                        .unwrap();
                    assert_eq!(c.content_insets, c.stable_content_insets);
                    insets_of(&c.content_insets.unwrap())
                })
                .collect::<Vec<_>>()
        };
        let in_slot = Insets {
            left: 680,
            top: 80,
            ..Default::default()
        };
        let whole = Insets::default();
        // margins 180/180/0/0, content and stable content 80/0/680/0
        let wire = "0a220a0a08b40110b4011800200012090850100018a80520001a090850100018a8052000";
        let reply = |c: Insets| {
            encode(&UpdateUiConfigRequest {
                ui_config: Some(UiConfig {
                    content_insets: Some(discovery::display_insets(c)),
                    ..Default::default()
                }),
            })
        };
        // The phone's answer, and whether it took the area.
        let cases: [(&str, Option<Vec<u8>>, bool); 5] = [
            ("echo", Some(reply(in_slot)), true),
            ("bare", Some(Vec::new()), true),
            ("other insets", Some(reply(whole)), false),
            ("unreadable", Some(vec![0x0a, 0x05]), false),
            ("silence", None, false),
        ];
        for (name, answer, took) in cases {
            let (mut s, _tx) = session(cfg.clone());
            assert!(
                s.set_ui_area(slot).is_empty(),
                "{name}: asked before running"
            );
            s.on_link_control(&serde_json::json!({ "type": "ready" }));
            s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
            let out = s.on_message(ch::VIDEO, media_msg::SETUP, &[0x08, 0x03]);
            assert_eq!(asked(&out), [in_slot], "{name}: sent once running");
            let sent = frames(&out)
                .into_iter()
                .find(|f| f.msg_id == media_msg::UPDATE_UI_CONFIG_REQUEST);
            assert_eq!(crate::log::hex(&sent.unwrap().payload), wire, "{name}");
            assert!(out.contains(&Out::After(UI_AREA_REPLY, Timer::UiAreaReply(1))));
            // One in flight: a newer ask waits for the answer.
            assert!(
                asked(&s.set_ui_area(full)).is_empty(),
                "{name}: second in flight"
            );
            assert!(
                asked(&s.set_ui_area(slot)).is_empty(),
                "{name}: second in flight"
            );
            let out = match answer {
                Some(a) => s.on_message(ch::VIDEO, media_msg::UPDATE_UI_CONFIG_REPLY, &a),
                None => s.on_timer(Timer::UiAreaReply(1)),
            };
            let area = took.then_some(slot);
            assert_eq!(events(&out), [SessionEvent::UiArea(area)], "{name}");
            // Not taken: the phone is set back to the whole screen.
            assert_eq!(
                asked(&out),
                if took { vec![] } else { vec![whole] },
                "{name}"
            );
            // Taken, the next area goes out; not, nothing more this session.
            let out = s.set_ui_area(full);
            assert_eq!(
                asked(&out),
                if took { vec![whole] } else { vec![] },
                "{name}"
            );
            assert!(
                s.on_timer(Timer::UiAreaReply(1)).is_empty(),
                "{name}: stale timer"
            );
            assert!(
                s.on_message(ch::VIDEO, media_msg::UPDATE_UI_CONFIG_REPLY, &[])
                    .iter()
                    .all(|o| took || !matches!(o, Out::Event(_))),
                "{name}: late reply"
            );
        }
        // What the phone already lays out for needs no ask.
        let (mut s, _tx) = running(cfg);
        let out = s.set_ui_area(full);
        assert_eq!(
            (asked(&out), events(&out)),
            (vec![], vec![SessionEvent::UiArea(Some(full))])
        );
        assert!(s.set_ui_area(full).is_empty());
    }

    #[test]
    fn the_video_setup_starts_the_session() {
        let (mut s, _tx) = session(AaConfig {
            hevc_supported: true,
            ..Default::default()
        });
        s.on_link_control(&serde_json::json!({ "type": "ready" }));
        s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
        let out = s.on_message(ch::VIDEO, media_msg::SETUP, &[0x08, 0x07]);
        assert_eq!(
            events(&out),
            [
                SessionEvent::VideoCodec(VideoCodec::H265),
                SessionEvent::Connected
            ]
        );
        assert_eq!(
            frames(&out),
            [
                Frame::new(
                    ch::VIDEO,
                    frame_flags::ENC_SIGNAL,
                    media_msg::CONFIG,
                    [0x08, 0x02, 0x10, 0x01, 0x18, 0x00]
                ),
                Frame::new(
                    ch::VIDEO,
                    frame_flags::ENC_SIGNAL,
                    media_msg::VIDEO_FOCUS_NOTIFICATION,
                    focus(VideoFocusMode::Projected)
                ),
            ]
        );
        let out = s.on_message(ch::VIDEO, media_msg::SETUP, &[0x08, 0x07]);
        assert_eq!(events(&out), [SessionEvent::Connected]);
        assert!(s.on_message(ch::VIDEO, media_msg::SETUP, &[]).is_empty());
    }

    #[test]
    fn encrypted_frames_wait_for_auth_and_nothing_goes_out_closed() {
        let (mut s, _tx) = session(AaConfig::default());
        assert!(
            s.on_message(ch::SENSOR, sensor_msg::REQUEST, &[0x08, 0x0d])
                .is_empty()
        );
        let out = s.on_message(ch::CONTROL, ctrl_msg::PING_REQUEST, &[0x08, 0x01]);
        assert_eq!(frames(&out).len(), 1);
        assert_eq!(frames(&out)[0].flags, frame_flags::PLAINTEXT);
        let out = s.close("bye");
        assert_eq!(
            out,
            [
                Out::Destroy,
                Out::Event(SessionEvent::Disconnected("bye".into()))
            ]
        );
        assert_eq!(s.close("again"), [Out::Destroy]);
        assert!(
            s.on_message(ch::CONTROL, ctrl_msg::PING_REQUEST, &[0x08, 0x01])
                .is_empty()
        );
        assert!(s.on_link_closed(None).is_empty());
    }

    // The config's night answers the phone's night sensor start, over a
    // NightMode sensor given before the session runs.
    #[test]
    fn the_night_sensor_starts_in_the_cars_night() {
        for (forced, car, want) in [
            (None, None, 0x00),
            (None, Some(true), 0x01),
            (Some(true), None, 0x01),
            (Some(false), Some(true), 0x00),
            (Some(true), Some(false), 0x01),
        ] {
            let (mut s, tx) = session(AaConfig::default());
            tx.send_modify(|c| c.initial_night_mode = forced);
            if let Some(night) = car {
                assert!(s.send_sensor(&Sensor::NightMode(night)).is_empty());
            }
            s.on_link_control(&serde_json::json!({ "type": "ready" }));
            s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
            s.on_message(ch::VIDEO, media_msg::SETUP, &[0x08, 0x07]);
            let out = s.on_message(ch::SENSOR, sensor_msg::REQUEST, &[0x08, 0x0a]);
            assert_eq!(
                frames(&out)[1].payload,
                [0x52, 0x02, 0x08, want],
                "forced {forced:?}, car {car:?}"
            );
        }
    }

    #[test]
    fn a_config_change_reaches_the_session() {
        let (mut s, tx) = session(AaConfig::default());
        s.on_link_control(&serde_json::json!({ "type": "ready" }));
        tx.send_modify(|c| {
            c.hevc_supported = true;
            c.initial_night_mode = Some(true);
            c.wifi_ssid = "Car".into();
        });
        let out = s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
        let offer = frames(&out)
            .into_iter()
            .find(|f| f.msg_id == ctrl_msg::SERVICE_DISCOVERY_RESPONSE)
            .unwrap();
        let offer = ServiceDiscoveryResponse::decode(offer.payload.as_slice()).unwrap();
        let main = offer.services[0].media_sink.as_ref().unwrap();
        assert_eq!(main.codec_type, Some(MediaCodecType::VideoH265 as i32));
        s.on_message(ch::VIDEO, media_msg::SETUP, &[0x08, 0x07]);
        let out = s.on_message(ch::SENSOR, sensor_msg::REQUEST, &[0x08, 0x0a]);
        assert_eq!(frames(&out)[1].payload, [0x52, 0x02, 0x08, 0x01]);
        tx.send_modify(|c| c.wifi_password = "pw".into());
        let out = s.on_message(ch::WIFI, wifi_msg::CREDENTIALS_REQUEST, &[]);
        assert_eq!(
            frames(&out)[0].payload,
            [
                0x0a, 0x02, b'p', b'w', 0x10, 0x05, 0x1a, 0x03, b'C', b'a', b'r', 0x28, 0x00
            ]
        );
        tx.send_modify(|c| c.video_width = Some(1920));
        assert_eq!(s.geometry().tier_width, 1280);
    }

    #[test]
    fn the_phone_encodes_only_while_its_picture_shows() {
        #[derive(Debug, Clone, Copy)]
        enum Step {
            Shown(bool),
            /// The grace ends: every armed hide timer fires.
            Grace,
            Asks(u8),
            Keyframe,
            Run,
        }
        use Step::*;
        const NATIVE: &[u8] = &[8, 2, 16, 1];
        const PROJECTED: &[u8] = &[8, 1, 16, 1];
        const ANSWER: &[u8] = &[8, 1];
        const KEYFRAME: &[u8] = &[8, 2];
        // (name, starts running, steps with the focus each sends on the main channel)
        type Case = (&'static str, bool, Vec<(Step, Vec<&'static [u8]>)>);
        let cases: Vec<Case> = vec![
            (
                "hidden past the grace, shown again",
                true,
                vec![
                    (Shown(false), vec![]),
                    (Grace, vec![NATIVE]),
                    (Grace, vec![]),
                    (Shown(true), vec![PROJECTED]),
                    (Shown(true), vec![]),
                ],
            ),
            (
                "a quick flip keeps the encoder",
                true,
                vec![
                    (Shown(false), vec![]),
                    (Shown(true), vec![]),
                    (Grace, vec![]),
                ],
            ),
            (
                "no keyframe trick under native: showing brings one",
                true,
                vec![
                    (Keyframe, vec![KEYFRAME]),
                    (Shown(false), vec![]),
                    (Grace, vec![NATIVE]),
                    (Keyframe, vec![]),
                    (Shown(true), vec![PROJECTED]),
                ],
            ),
            (
                "the phone asks for the car's UI, then LIVI hides it",
                true,
                vec![
                    (Asks(2), vec![ANSWER]),
                    (Grace, vec![]),
                    (Shown(false), vec![]),
                    (Grace, vec![NATIVE]),
                ],
            ),
            (
                "the phone takes focus back while hidden: native again after the grace",
                true,
                vec![
                    (Shown(false), vec![]),
                    (Grace, vec![NATIVE]),
                    (Asks(1), vec![ANSWER]),
                    (Grace, vec![NATIVE]),
                    (Shown(true), vec![PROJECTED]),
                ],
            ),
            (
                "hidden from the start: setup sends projected, native after the grace",
                false,
                vec![
                    (Shown(false), vec![]),
                    (Grace, vec![]),
                    (Run, vec![ANSWER]),
                    (Grace, vec![NATIVE]),
                ],
            ),
            (
                "always shown (the setting off): never native",
                true,
                vec![
                    (Asks(1), vec![ANSWER]),
                    (Grace, vec![]),
                    (Keyframe, vec![KEYFRAME]),
                ],
            ),
        ];
        for (name, started, steps) in cases {
            let (mut s, _tx) = if started {
                running(AaConfig::default())
            } else {
                session(AaConfig::default())
            };
            let mut armed = Vec::new();
            for (i, (step, want)) in steps.into_iter().enumerate() {
                let out = match step {
                    Shown(shown) => s.set_video_shown(shown),
                    Grace => std::mem::take(&mut armed)
                        .into_iter()
                        .flat_map(|t| s.on_timer(t))
                        .collect(),
                    Asks(mode) => {
                        s.on_message(ch::VIDEO, media_msg::VIDEO_FOCUS_REQUEST, &[0x10, mode])
                    }
                    Keyframe => s.request_main_keyframe(),
                    Run => {
                        s.on_link_control(&serde_json::json!({ "type": "ready" }));
                        s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
                        s.on_message(ch::VIDEO, media_msg::SETUP, &[0x08, 0x03])
                    }
                };
                armed.extend(out.iter().filter_map(|o| match o {
                    Out::After(d, t @ Timer::VideoHidden(_)) => {
                        assert_eq!(*d, HIDDEN_GRACE);
                        Some(*t)
                    }
                    _ => None,
                }));
                let sent: Vec<Vec<u8>> = frames(&out)
                    .into_iter()
                    .filter(|f| {
                        f.ch == ch::VIDEO && f.msg_id == media_msg::VIDEO_FOCUS_NOTIFICATION
                    })
                    .map(|f| f.payload)
                    .collect();
                assert_eq!(sent, want, "{name}: step {i} {step:?}");
            }
        }
    }

    #[test]
    fn a_subscription_gets_the_last_reported_value() {
        let (mut s, _tx) = running(AaConfig::default());
        let subscribe = |s: &mut Session, sensor_type: u8| {
            let out = s.on_message(ch::SENSOR, sensor_msg::REQUEST, &[0x08, sensor_type]);
            frames(&out).get(1).map(|f| f.payload.clone())
        };
        assert_eq!(
            subscribe(&mut s, 13),
            sensors::batch(&Sensor::DrivingStatus(0))
        );
        assert_eq!(subscribe(&mut s, 4), None);
        for sensor in [
            Sensor::NightMode(true),
            Sensor::DrivingStatus(31),
            Sensor::ParkingBrake(true),
            Sensor::Gear(5),
        ] {
            s.send_sensor(&sensor);
            let sensor_type = sensors::sensor_type(&sensor) as u8;
            assert_eq!(subscribe(&mut s, sensor_type), sensors::batch(&sensor));
        }
    }

    #[test]
    fn the_credentials_name_the_security_on_air() {
        let (mut s, tx) = running(AaConfig::default());
        for (security, mode) in [
            (Security::Wpa2, 5),
            (Security::Wpa3, 11),
            (Security::Wpa2Wpa3, 11),
        ] {
            tx.send_modify(|c| c.wifi_security = security);
            let out = s.on_message(ch::WIFI, wifi_msg::CREDENTIALS_REQUEST, &[]);
            assert!(
                frames(&out)[0]
                    .payload
                    .windows(2)
                    .any(|w| w == [0x10, mode]),
                "{security}"
            );
        }
    }

    #[test]
    fn a_second_discovery_keeps_one_ping_interval() {
        let (mut s, _tx) = running(AaConfig::default());
        let out = s.on_message(ch::CONTROL, ctrl_msg::SERVICE_DISCOVERY_REQUEST, &[]);
        assert!(!out.iter().any(|o| matches!(o, Out::Ping(Some(_)))));
        assert_eq!(s.state(), State::ChannelSetup);
        assert_eq!(
            s.close("x")
                .iter()
                .filter(|o| **o == Out::Ping(None))
                .count(),
            1
        );
    }

    #[test]
    fn calls_and_unreadable_setups() {
        let (mut s, _tx) = running(AaConfig::default());
        let out = s.on_message(
            ch::PHONE_STATUS,
            phone_msg::STATUS,
            &[0x0a, 0x06, 0x08, 0x01, 0x10, 0x3c, 0x1a, 0x00],
        );
        assert_eq!(
            events(&out),
            [SessionEvent::Calls {
                ip: "10.0.0.5".into(),
                calls: vec![PhoneCall {
                    state: CallState::InCall,
                    duration_s: 60,
                    number: Some(String::new()),
                    caller_id: None,
                    number_type: None,
                    thumbnail: None,
                }]
            }]
        );
        assert!(
            s.on_message(
                ch::PHONE_STATUS,
                phone_msg::STATUS,
                &[0x0a, 0x02, 0x08, 0x01]
            )
            .is_empty()
        );
        assert!(
            s.on_message(ch::MEDIA_AUDIO, media_msg::SETUP, &[0x10, 0x01])
                .is_empty()
        );
        let gps = crate::sensors::GpsFix {
            lat_deg: f64::INFINITY,
            lng_deg: 1.0,
            accuracy_m: None,
            altitude_m: None,
            speed_ms: None,
            bearing_deg: None,
        };
        assert!(s.send_sensor(&Sensor::Gps(gps)).is_empty());
        assert_eq!(s.mic_format(), (16000, 1));
        assert_eq!(
            s.request_shutdown(1).last(),
            Some(&Out::After(SHUTDOWN_ACK, Timer::ShutdownTimeout))
        );
        let out = s.on_message(ch::CONTROL, ctrl_msg::BYEBYE_RESPONSE, &[]);
        assert_eq!(out.last(), Some(&Out::ShutdownDone));
        assert_eq!(s.request_shutdown(1), [Out::ShutdownDone]);
        assert!(s.on_timer(Timer::ShutdownTimeout).is_empty());
    }
}
