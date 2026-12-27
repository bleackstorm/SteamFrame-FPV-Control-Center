use crate::dvr::{parse_srt_content, SrtCue};
use anyhow::{anyhow, Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use parking_lot::Mutex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Formate une durée en secondes en `MM:SS` ou `H:MM:SS`.
pub fn format_playback_time(secs: f64) -> String {
    let total = if secs.is_finite() && secs >= 0.0 {
        secs.floor() as u64
    } else {
        0
    };
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let s = total % 60;
    if hours > 0 {
        format!("{}:{:02}:{:02}", hours, mins, s)
    } else {
        format!("{:02}:{:02}", mins, s)
    }
}

struct PlayerFrameSlot {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    seq: u64,
}

/// Lecteur vidéo intégré GPUI basé sur GStreamer (`filesrc -> decodebin3 -> videoconvert -> BGRA appsink`).
pub struct InAppVideoPlayer {
    path: PathBuf,
    filename: String,
    pipeline: gst::Pipeline,
    frame_slot: Arc<Mutex<PlayerFrameSlot>>,
    paused: bool,
    eos_reached: bool,
    last_error: Option<String>,
    srt_cues: Vec<SrtCue>,
}

impl InAppVideoPlayer {
    pub fn open(path: &Path) -> Result<Self> {
        gst::init().context("Échec d'initialisation GStreamer pour le lecteur intégré")?;
        if !path.is_file() {
            return Err(anyhow!("Fichier vidéo introuvable : {:?}", path));
        }

        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("video")
            .to_string();

        let pipeline = gst::Pipeline::new();
        let filesrc = gst::ElementFactory::make("filesrc")
            .property("location", path.to_str().ok_or_else(|| anyhow!("Chemin UTF-8 invalide"))?)
            .build()
            .context("Élément GStreamer 'filesrc' introuvable")?;
        // Utiliser `decodebin3` en priorité (fallback `decodebin`) : sur V4L2 ARM64 (`v4l2h265dec` /
        // `v4l2h264dec`), `decodebin` négocie `memory:DMABuf / DMA_DRM` avant liaison avec `videoconvert`,
        // ce qui échoue en `not-negotiated` (`Internal data stream error`). `decodebin3` négocie la sortie
        // matérielle `video/x-raw, format=NV12` compatible avec `videoconvert`.
        let decodebin = gst::ElementFactory::make("decodebin3")
            .build()
            .or_else(|_| gst::ElementFactory::make("decodebin").build())
            .context("Élément GStreamer 'decodebin3'/'decodebin' introuvable")?;
        let videoconvert = gst::ElementFactory::make("videoconvert")
            .build()
            .context("Élément GStreamer 'videoconvert' introuvable")?;
        let capsfilter = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("format", "BGRA")
                    .build(),
            )
            .build()
            .context("Élément GStreamer 'capsfilter' introuvable")?;
        let appsink = gst_app::AppSink::builder()
            .name("player_sink")
            .sync(true)
            .max_buffers(2)
            .drop(true)
            .build();

        pipeline
            .add_many([
                &filesrc,
                &decodebin,
                &videoconvert,
                &capsfilter,
                appsink.upcast_ref(),
            ])
            .context("Impossible d'ajouter les éléments au pipeline lecteur")?;
        gst::Element::link_many([&filesrc, &decodebin])
            .context("Impossible de relier filesrc -> decodebin")?;
        gst::Element::link_many([&videoconvert, &capsfilter, appsink.upcast_ref()])
            .context("Impossible de relier videoconvert -> capsfilter -> appsink")?;

        let vc_weak = videoconvert.downgrade();
        decodebin.connect_pad_added(move |_src, new_pad| {
            let Some(vc) = vc_weak.upgrade() else {
                return;
            };
            let Some(sink_pad) = vc.static_pad("sink") else {
                return;
            };
            if sink_pad.is_linked() {
                return;
            }
            let is_video = new_pad
                .stream()
                .map(|s| s.stream_type().contains(gst::StreamType::VIDEO))
                .unwrap_or(false)
                || new_pad
                    .current_caps()
                    .or_else(|| Some(new_pad.query_caps(None)))
                    .and_then(|caps| caps.structure(0).map(|s| s.name().starts_with("video/")))
                    .unwrap_or(false);
            if is_video {
                if let Err(err) = new_pad.link(&sink_pad) {
                    log::warn!("[Lecteur DVR] Échec liaison pad vidéo : {:?}", err);
                }
            }
        });

        let frame_slot = Arc::new(Mutex::new(PlayerFrameSlot {
            width: 0,
            height: 0,
            bgra: Vec::new(),
            seq: 0,
        }));
        let slot_cb = Arc::clone(&frame_slot);

        appsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let Some(caps) = sample.caps() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let Ok(info) = gst_video::VideoInfo::from_caps(caps) else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let Some(buffer) = sample.buffer() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let Ok(vframe) = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)
                    else {
                        return Ok(gst::FlowSuccess::Ok);
                    };

                    let w = vframe.width();
                    let h = vframe.height();
                    if w == 0 || h == 0 {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let Some(&raw_stride) = vframe.plane_stride().first() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    if raw_stride <= 0 {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let stride = raw_stride as usize;
                    let row_bytes = (w as usize) * 4;
                    let data = vframe.plane_data(0).unwrap_or(&[]);

                    let mut slot = slot_cb.lock();
                    let needed = row_bytes * (h as usize);
                    if slot.bgra.len() != needed {
                        slot.bgra.resize(needed, 0);
                    }
                    if stride == row_bytes && data.len() >= needed {
                        slot.bgra.copy_from_slice(&data[..needed]);
                    } else {
                        for row in 0..(h as usize) {
                            let src_start = row * stride;
                            let src_end = src_start + row_bytes;
                            let dst_start = row * row_bytes;
                            if src_end <= data.len() && dst_start + row_bytes <= slot.bgra.len() {
                                slot.bgra[dst_start..dst_start + row_bytes]
                                    .copy_from_slice(&data[src_start..src_end]);
                            }
                        }
                    }
                    slot.width = w;
                    slot.height = h;
                    slot.seq = slot.seq.wrapping_add(1);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(anyhow!("Impossible de démarrer la lecture vidéo : {}", e));
        }

        let srt_path = path.with_extension("srt");
        let srt_cues = if srt_path.is_file() {
            fs::read_to_string(&srt_path)
                .map(|c| parse_srt_content(&c))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        log::info!(
            "[Lecteur DVR] Ouverture de '{}' ({} sous-titres .srt)",
            filename,
            srt_cues.len()
        );

        Ok(Self {
            path: path.to_path_buf(),
            filename,
            pipeline,
            frame_slot,
            paused: false,
            eos_reached: false,
            last_error: None,
            srt_cues,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn filename(&self) -> &str {
        &self.filename
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn is_eos(&self) -> bool {
        self.eos_reached
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn has_subtitles(&self) -> bool {
        !self.srt_cues.is_empty()
    }

    /// Retourne la dernière trame BGRA décodée si son numéro de séquence est plus récent que `last_seq`.
    pub fn take_frame_if_newer(&self, last_seq: u64) -> Option<(u32, u32, Vec<u8>, u64)> {
        let slot = self.frame_slot.lock();
        if slot.seq != last_seq && slot.width > 0 && slot.height > 0 && !slot.bgra.is_empty() {
            Some((slot.width, slot.height, slot.bgra.clone(), slot.seq))
        } else {
            None
        }
    }

    /// Sonde le bus GStreamer (non-bloquant) pour détecter la fin du fichier (EOS) ou une erreur.
    pub fn poll_bus(&mut self) -> bool {
        let mut changed = false;
        if let Some(bus) = self.pipeline.bus() {
            while let Some(msg) = bus.pop() {
                use gst::MessageView;
                match msg.view() {
                    MessageView::Eos(..) => {
                        self.eos_reached = true;
                        self.paused = true;
                        let _ = self.pipeline.set_state(gst::State::Paused);
                        changed = true;
                    }
                    MessageView::Error(err) => {
                        let msg_str = format!("Erreur lecture : {}", err.error());
                        log::warn!("[Lecteur DVR] {} (détail: {:?})", msg_str, err.debug());
                        self.last_error = Some(msg_str);
                        self.paused = true;
                        let _ = self.pipeline.set_state(gst::State::Paused);
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        changed
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            let _ = self.pipeline.set_state(gst::State::Paused);
            self.paused = true;
        } else {
            if self.eos_reached {
                self.seek_to_secs(0.0);
                self.eos_reached = false;
            }
            let _ = self.pipeline.set_state(gst::State::Playing);
            self.paused = false;
        }
    }

    pub fn toggle_play_pause(&mut self) {
        self.set_paused(!self.paused);
    }

    pub fn seek_to_secs(&mut self, secs: f64) {
        let clamped = secs.max(0.0);
        let ns = (clamped * 1_000_000_000.0) as u64;
        let _ = self.pipeline.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
            gst::ClockTime::from_nseconds(ns),
        );
        self.eos_reached = false;
    }

    pub fn seek_relative_secs(&mut self, delta_secs: f64) {
        let (pos, dur) = self.position_and_duration_secs();
        let target = if dur > 0.0 {
            (pos + delta_secs).clamp(0.0, dur)
        } else {
            (pos + delta_secs).max(0.0)
        };
        self.seek_to_secs(target);
    }

    pub fn position_and_duration_secs(&self) -> (f64, f64) {
        let pos = self
            .pipeline
            .query_position::<gst::ClockTime>()
            .map(|t| t.nseconds() as f64 / 1_000_000_000.0)
            .unwrap_or(0.0);
        let dur = self
            .pipeline
            .query_duration::<gst::ClockTime>()
            .map(|t| t.nseconds() as f64 / 1_000_000_000.0)
            .unwrap_or(0.0);
        (pos, dur)
    }

    pub fn active_subtitle(&self, pos_secs: f64) -> Option<&str> {
        if self.srt_cues.is_empty() || !pos_secs.is_finite() || pos_secs < 0.0 {
            return None;
        }
        let pos_ms = (pos_secs * 1000.0) as u64;
        self.srt_cues
            .iter()
            .find(|c| pos_ms >= c.start_ms && pos_ms <= c.end_ms)
            .map(|c| c.text.as_str())
    }
}

impl Drop for InAppVideoPlayer {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_srt_timestamp_and_cues() {
        assert_eq!(crate::dvr::parse_srt_timestamp_ms("00:00:00,000"), Some(0));
        assert_eq!(crate::dvr::parse_srt_timestamp_ms("01:02:03,456"), Some(3_723_456));
        assert_eq!(crate::dvr::parse_srt_timestamp_ms("00:00:12.500"), Some(12_500));

        let srt = "1\n00:00:01,000 --> 00:00:03,500\nBAT 15.2V | LQ 99%\n\n\
                   2\n00:00:04,000 --> 00:00:06,000\nSPD 24 km/h\nG2 ARMED\n";
        let cues = parse_srt_content(srt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_ms, 1000);
        assert_eq!(cues[0].end_ms, 3500);
        assert_eq!(cues[0].text, "BAT 15.2V | LQ 99%");
        assert_eq!(cues[1].text, "SPD 24 km/h | G2 ARMED");
    }

    #[test]
    fn test_format_playback_time() {
        assert_eq!(format_playback_time(0.0), "00:00");
        assert_eq!(format_playback_time(65.9), "01:05");
        assert_eq!(format_playback_time(3661.0), "1:01:01");
        assert_eq!(format_playback_time(-5.0), "00:00");
    }

    #[test]
    fn test_in_app_player_decodes_generated_mkv() {
        let dir = std::env::temp_dir().join(format!(
            "steamframe_player_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let dir_str = dir.to_string_lossy().to_string();

        let video_path = crate::dvr::generate_test_recording_file(
            &dir_str,
            crate::dvr::DvrContainer::Mkv,
            2,
        )
        .expect("génération vidéo de test");

        let mut player = InAppVideoPlayer::open(&video_path).expect("ouverture InAppVideoPlayer");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got_frame = false;
        while std::time::Instant::now() < deadline {
            player.poll_bus();
            assert!(
                player.last_error().is_none(),
                "erreur lecture InAppVideoPlayer : {:?}",
                player.last_error()
            );
            if let Some((w, h, bgra, seq)) = player.take_frame_if_newer(0) {
                assert!(w > 0 && h > 0 && seq > 0);
                assert_eq!(bgra.len(), (w as usize) * (h as usize) * 4);
                got_frame = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(got_frame, "aucune trame BGRA reçue par InAppVideoPlayer");

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }
}
