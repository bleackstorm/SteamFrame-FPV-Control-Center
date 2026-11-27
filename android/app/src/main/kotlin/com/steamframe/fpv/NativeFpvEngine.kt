package com.steamframe.fpv

import org.json.JSONObject

data class VideoMetricsSnapshot(
    val fps: Float = 0f,
    val jitterMs: Float = 0f,
    val bitrateKbps: Int = 0,
    val droppedPackets: Long = 0L,
    val receivedPackets: Long = 0L,
    val signalLive: Boolean = false,
)

data class TelemetrySnapshot(
    val live: Boolean = false,
    val batteryV: Float = 0f,
    val cells: Int = 0,
    val cellV: Float = 0f,
    val batteryPct: Int = -1,
    val rssiDbm: Int = -127,
    val linkQuality: Int = 0,
    val sats: Int = 0,
    val gpsFix: Boolean = false,
    val altitudeM: Float = 0f,
    val speedKmh: Float = 0f,
    val homeDistM: Float = -1f,
    val homeBearingDeg: Float = 0f,
    val flightMode: String = "",
    val srtLine: String = "",
)

data class G29Snapshot(
    val live: Boolean = false,
    val armed: Boolean = false,
    val failsafe: Boolean = false,
    val gear: Int = 0,
    val gearLabel: String = "N",
    val steeringPct: Int = 0,
    val throttlePct: Int = 0,
    val brakePct: Int = 0,
    val toast: String = "",
    val source: String = "Volant G29",
)

data class FpvSnapshot(
    val video: VideoMetricsSnapshot = VideoMetricsSnapshot(),
    val telemetry: TelemetrySnapshot = TelemetrySnapshot(),
    val g29: G29Snapshot = G29Snapshot(),
) {
    companion object {
        fun fromJson(raw: String): FpvSnapshot {
            return try {
                val root = JSONObject(raw)
                val v = root.optJSONObject("video")
                val t = root.optJSONObject("telemetry")
                val g = root.optJSONObject("g29")
                FpvSnapshot(
                    video = if (v != null) VideoMetricsSnapshot(
                        fps = v.optDouble("fps", 0.0).toFloat(),
                        jitterMs = v.optDouble("jitterMs", 0.0).toFloat(),
                        bitrateKbps = v.optInt("bitrateKbps", 0),
                        droppedPackets = v.optLong("droppedPackets", 0L),
                        receivedPackets = v.optLong("receivedPackets", 0L),
                        signalLive = v.optBoolean("signalLive", false),
                    ) else VideoMetricsSnapshot(),
                    telemetry = if (t != null) TelemetrySnapshot(
                        live = t.optBoolean("live", false),
                        batteryV = t.optDouble("batteryV", 0.0).toFloat(),
                        cells = t.optInt("cells", 0),
                        cellV = t.optDouble("cellV", 0.0).toFloat(),
                        batteryPct = t.optInt("batteryPct", -1),
                        rssiDbm = t.optInt("rssiDbm", -127),
                        linkQuality = t.optInt("linkQuality", 0),
                        sats = t.optInt("sats", 0),
                        gpsFix = t.optBoolean("gpsFix", false),
                        altitudeM = t.optDouble("altitudeM", 0.0).toFloat(),
                        speedKmh = t.optDouble("speedKmh", 0.0).toFloat(),
                        homeDistM = t.optDouble("homeDistM", -1.0).toFloat(),
                        homeBearingDeg = t.optDouble("homeBearingDeg", 0.0).toFloat(),
                        flightMode = t.optString("flightMode", ""),
                        srtLine = t.optString("srtLine", ""),
                    ) else TelemetrySnapshot(),
                    g29 = if (g != null) G29Snapshot(
                        live = g.optBoolean("live", false),
                        armed = g.optBoolean("armed", false),
                        failsafe = g.optBoolean("failsafe", false),
                        gear = g.optInt("gear", 0),
                        gearLabel = g.optString("gearLabel", "N"),
                        steeringPct = g.optInt("steeringPct", 0),
                        throttlePct = g.optInt("throttlePct", 0),
                        brakePct = g.optInt("brakePct", 0),
                        toast = g.optString("toast", ""),
                        source = g.optString("source", "Volant G29"),
                    ) else G29Snapshot(),
                )
            } catch (_: Exception) {
                FpvSnapshot()
            }
        }
    }
}

interface NativeFpvCallback {
    fun onVideoNal(data: ByteArray, ptsUs: Long, isKeyframe: Boolean, isCodecConfig: Boolean)
    fun onG29Action(actionCode: Int)
}

object NativeFpvEngine {
    const val ACTION_TOGGLE_DVR = 1
    const val ACTION_TOGGLE_OSD = 2
    const val ACTION_RECENTER_HT = 3

    init {
        System.loadLibrary("fpv_android_ffi")
    }

    @JvmStatic
    external fun nativeStart(
        callback: NativeFpvCallback,
        videoPort: Int,
        codec: String,
        transport: String,
        g29Port: Int,
        telemetryPort: Int,
    ): Long

    @JvmStatic
    external fun nativeStop(handle: Long)

    @JvmStatic
    external fun nativeSyncUiFlags(handle: Long, dvrActive: Boolean, osdActive: Boolean)

    @JvmStatic
    external fun nativePollSnapshotJson(handle: Long): String

    @JvmStatic
    external fun nativePingRadxa(radxaIp: String, port: Int): Float
}
