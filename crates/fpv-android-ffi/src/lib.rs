use fpv_core::{
    FpvControlTarget, G29BridgeReceiver, G29State, StreamTransport, TelemetryReceiver,
    TelemetryState, UdpVideoMetrics, UdpVideoReceiver, VideoCodec,
};
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong, jstring};
use jni::{JNIEnv, JavaVM};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Codes d'action transmis à Kotlin lorsqu'un bouton du volant G29 (`$G29_EVT`) est pressé.
const ACTION_TOGGLE_DVR: i32 = 1;
const ACTION_TOGGLE_OSD: i32 = 2;
const ACTION_RECENTER_HT: i32 = 3;

struct AndroidControlTarget {
    vm: Arc<JavaVM>,
    callback: Arc<GlobalRef>,
    dvr_active: Arc<AtomicBool>,
    osd_active: Arc<AtomicBool>,
}

impl AndroidControlTarget {
    fn dispatch_action(&self, action: i32) {
        if let Ok(mut env) = self.vm.attach_current_thread() {
            let _ = env.call_method(
                self.callback.as_obj(),
                "onG29Action",
                "(I)V",
                &[JValue::Int(action)],
            );
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
        }
    }
}

impl FpvControlTarget for AndroidControlTarget {
    fn request_recenter(&self) {
        self.dispatch_action(ACTION_RECENTER_HT);
    }

    fn toggle_dvr(&self) -> bool {
        let next = !self.dvr_active.load(Ordering::Acquire);
        self.dvr_active.store(next, Ordering::Release);
        self.dispatch_action(ACTION_TOGGLE_DVR);
        next
    }

    fn toggle_telemetry(&self) -> bool {
        let next = !self.osd_active.load(Ordering::Acquire);
        self.osd_active.store(next, Ordering::Release);
        self.dispatch_action(ACTION_TOGGLE_OSD);
        next
    }
}

struct FpvAndroidSession {
    _video: UdpVideoReceiver,
    video_metrics: Arc<Mutex<UdpVideoMetrics>>,
    _telemetry: Option<TelemetryReceiver>,
    telemetry_state: Arc<Mutex<TelemetryState>>,
    _g29: Option<G29BridgeReceiver>,
    g29_state: Arc<Mutex<G29State>>,
    dvr_active: Arc<AtomicBool>,
    osd_active: Arc<AtomicBool>,
}

fn init_logging() {
    #[cfg(target_os = "android")]
    {
        use std::sync::Once;
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            android_logger::init_once(
                android_logger::Config::default()
                    .with_max_level(log::LevelFilter::Info)
                    .with_tag("SteamFrameFPV"),
            );
        });
    }
}

fn jstring_to_rust(env: &mut JNIEnv, s: JString) -> String {
    env.get_string(&s)
        .map(|js| js.into())
        .unwrap_or_default()
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[inline]
fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

#[no_mangle]
pub extern "system" fn Java_com_steamframe_fpv_NativeFpvEngine_nativeStart(
    mut env: JNIEnv,
    _class: JClass,
    callback: JObject,
    video_port: jint,
    codec: JString,
    transport: JString,
    g29_port: jint,
    telemetry_port: jint,
) -> jlong {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        init_logging();

        let vm = match env.get_java_vm() {
            Ok(vm) => Arc::new(vm),
            Err(e) => {
                log::error!("[JNI] Impossible de récupérer JavaVM : {}", e);
                return 0;
            }
        };
        let callback_ref = match env.new_global_ref(callback) {
            Ok(r) => Arc::new(r),
            Err(e) => {
                log::error!("[JNI] Impossible de créer GlobalRef callback : {}", e);
                return 0;
            }
        };

        let codec_enum = VideoCodec::from_str(&jstring_to_rust(&mut env, codec));
        let transport_enum = StreamTransport::from_str(&jstring_to_rust(&mut env, transport));
        let v_port = video_port.clamp(1, 65535) as u16;
        let g_port = g29_port.clamp(1, 65535) as u16;
        let t_port = telemetry_port.clamp(1, 65535) as u16;

        // 1. Télémétrie MAVLink / CRSF (port 14551)
        let telemetry_rx = TelemetryReceiver::start("0.0.0.0", t_port).ok();
        let telemetry_state = telemetry_rx
            .as_ref()
            .map(|rx| rx.state())
            .unwrap_or_else(|| Arc::new(Mutex::new(TelemetryState::default())));

        // 2. Pont unifié G29 / CRSF / $G29_EVT (port 14552)
        let dvr_active = Arc::new(AtomicBool::new(false));
        let osd_active = Arc::new(AtomicBool::new(true));
        let control_target = AndroidControlTarget {
            vm: Arc::clone(&vm),
            callback: Arc::clone(&callback_ref),
            dvr_active: Arc::clone(&dvr_active),
            osd_active: Arc::clone(&osd_active),
        };
        let g29_rx = G29BridgeReceiver::start(
            "0.0.0.0",
            g_port,
            control_target,
            Some(Arc::clone(&telemetry_state)),
            Vec::new(),
        )
        .ok();
        let g29_state = g29_rx
            .as_ref()
            .map(|rx| rx.state())
            .unwrap_or_else(|| Arc::new(Mutex::new(G29State::default())));

        // 3. Récepteur vidéo UDP basse latence (port 5600) -> callback JNI vers MediaCodec
        // Le thread worker vidéo reste attaché en permanence à la JVM (zéro attach/detach par NAL),
        // et chaque NAL est encapsulé dans un `with_local_frame(8)` pour libérer immédiatement les refs locales.
        let vm_vid = Arc::clone(&vm);
        let cb_vid = Arc::clone(&callback_ref);
        let video_rx = match UdpVideoReceiver::start(
            "0.0.0.0",
            v_port,
            codec_enum,
            transport_enum,
            move |nal| {
                let env_res = vm_vid
                    .get_env()
                    .or_else(|_| vm_vid.attach_current_thread_permanently());
                if let Ok(mut jenv) = env_res {
                    let _ = jenv.with_local_frame(8, |env| -> jni::errors::Result<()> {
                        if let Ok(jbytes) = env.byte_array_from_slice(&nal.data) {
                            let obj = JObject::from(jbytes);
                            let _ = env.call_method(
                                cb_vid.as_obj(),
                                "onVideoNal",
                                "([BJZZ)V",
                                &[
                                    JValue::Object(&obj),
                                    JValue::Long(nal.pts_us as jlong),
                                    JValue::Bool(nal.is_keyframe as jboolean),
                                    JValue::Bool(nal.is_codec_config as jboolean),
                                ],
                            );
                            if env.exception_check().unwrap_or(false) {
                                let _ = env.exception_clear();
                            }
                        }
                        Ok(())
                    });
                }
            },
        ) {
            Ok(rx) => rx,
            Err(e) => {
                log::error!("[JNI] Échec ouverture UDP vidéo :{} : {}", v_port, e);
                return 0;
            }
        };
        let video_metrics = video_rx.metrics();

        let session = Box::new(FpvAndroidSession {
            _video: video_rx,
            video_metrics,
            _telemetry: telemetry_rx,
            telemetry_state,
            _g29: g29_rx,
            g29_state,
            dvr_active,
            osd_active,
        });
        Box::into_raw(session) as jlong
    }))
    .unwrap_or_else(|_| {
        log::error!("[JNI] Panic intercepté dans nativeStart");
        0
    })
}

#[no_mangle]
pub extern "system" fn Java_com_steamframe_fpv_NativeFpvEngine_nativeStop(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle != 0 {
            unsafe {
                let _ = Box::from_raw(handle as *mut FpvAndroidSession);
            }
            log::info!("[JNI] Session FpvAndroidSession arrêtée proprement.");
        }
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_steamframe_fpv_NativeFpvEngine_nativeSyncUiFlags(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    dvr_active: jboolean,
    osd_active: jboolean,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle == 0 {
            return;
        }
        let session = unsafe { &*(handle as *const FpvAndroidSession) };
        session.dvr_active.store(dvr_active != 0, Ordering::Release);
        session.osd_active.store(osd_active != 0, Ordering::Release);
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_steamframe_fpv_NativeFpvEngine_nativePollSnapshotJson(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        if handle == 0 {
            return env
                .new_string("{}")
                .map(|s| s.into_raw())
                .unwrap_or(std::ptr::null_mut());
        }
        let session = unsafe { &*(handle as *const FpvAndroidSession) };

        let vm = session.video_metrics.lock().clone();
        let ts = session.telemetry_state.lock().clone();
        let g29 = session.g29_state.lock().clone();

        let cell_v = if ts.battery_cells_detected > 0 {
            ts.battery_voltage_v / ts.battery_cells_detected as f32
        } else {
            0.0
        };
        let (home_dist_m, home_brg_deg) = ts.home_vector().unwrap_or((-1.0, 0.0));
        let toast = g29.active_toast().unwrap_or("");
        let srt_line = ts.format_dvr_srt_caption(0, g29.gear_label(), vm.fps, vm.jitter_ms);

        let json = format!(
            concat!(
                "{{",
                "\"video\":{{\"fps\":{:.1},\"jitterMs\":{:.2},\"bitrateKbps\":{:.0},\"droppedPackets\":{},\"receivedPackets\":{},\"signalLive\":{}}},",
                "\"telemetry\":{{\"live\":{},\"batteryV\":{:.2},\"cells\":{},\"cellV\":{:.2},\"batteryPct\":{},\"rssiDbm\":{},\"linkQuality\":{},\"sats\":{},\"gpsFix\":{},\"altitudeM\":{:.1},\"speedKmh\":{:.1},\"homeDistM\":{:.1},\"homeBearingDeg\":{:.1},\"flightMode\":\"{}\",\"srtLine\":\"{}\"}},",
                "\"g29\":{{\"live\":{},\"armed\":{},\"failsafe\":{},\"gear\":{},\"gearLabel\":\"{}\",\"steeringPct\":{},\"throttlePct\":{},\"brakePct\":{},\"toast\":\"{}\",\"source\":\"{}\"}}",
                "}}"
            ),
            finite_or(vm.fps, 0.0),
            finite_or(vm.jitter_ms, 0.0),
            finite_or(vm.bitrate_kbps, 0.0),
            vm.dropped_packets,
            vm.received_packets,
            vm.signal_live,
            ts.is_live(),
            finite_or(ts.battery_voltage_v, 0.0),
            ts.battery_cells_detected,
            finite_or(cell_v, 0.0),
            ts.battery_remaining_pct,
            ts.rssi_dbm,
            ts.link_quality_pct,
            ts.gps_sats,
            ts.gps_fix_valid,
            finite_or(ts.altitude_m, 0.0),
            finite_or(ts.groundspeed_ms * 3.6, 0.0),
            finite_or(home_dist_m, -1.0),
            finite_or(home_brg_deg, 0.0),
            escape_json_str(&ts.flight_mode),
            escape_json_str(&srt_line),
            g29.is_live(),
            g29.armed,
            g29.failsafe,
            g29.gear,
            escape_json_str(g29.gear_label()),
            g29.steering_pct,
            g29.throttle_pct,
            g29.brake_pct,
            escape_json_str(toast),
            escape_json_str(g29.remote_source.label()),
        );

        env.new_string(json)
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_steamframe_fpv_NativeFpvEngine_nativePingRadxa(
    mut env: JNIEnv,
    _class: JClass,
    radxa_ip: JString,
    port: jint,
) -> jfloat {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let ip = jstring_to_rust(&mut env, radxa_ip);
        let p = port.clamp(1, 65535) as u16;
        match G29BridgeReceiver::ping_radxa_relay(&ip, p) {
            Ok((rtt_ms, _uart_ok)) => rtt_ms,
            Err(_) => -1.0,
        }
    }))
    .unwrap_or(-1.0)
}
