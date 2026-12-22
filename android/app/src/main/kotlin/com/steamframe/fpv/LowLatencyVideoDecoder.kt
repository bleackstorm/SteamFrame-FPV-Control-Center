package com.steamframe.fpv

import android.content.ContentValues
import android.content.Context
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.MediaMuxer
import android.os.Environment
import android.provider.MediaStore
import android.util.Log
import android.view.Surface
import java.io.BufferedWriter
import java.io.File
import java.io.FileWriter
import java.nio.ByteBuffer
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Décodeur vidéo matériel ultra-basse latence (Snapdragon 8 Gen 1 / Tab S8 Ultra)
 * rendu directement en zéro-copie sur un [Surface] + enregistreur DVR MP4 (`MediaMuxer`) & `.srt`.
 */
class LowLatencyVideoDecoder(private val context: Context) {
    companion object {
        private const val TAG = "SteamFrameFPV.Video"
    }

    private val lock = Any()
    private var surface: Surface? = null
    private var codec: MediaCodec? = null
    private var mimeType: String = MediaFormat.MIMETYPE_VIDEO_AVC
    private var codecConfigured = false
    private var awaitingKeyframe = true

    // Cache SPS / PPS / VPS pour (re)configurer instantanément MediaCodec & MediaMuxer
    private var cachedConfigNals = mutableListOf<ByteArray>()
    private var drainThread: Thread? = null
    private val running = AtomicBoolean(false)

    // DVR MP4 natif (zéro ré-encodage) + sous-titres .srt
    private var muxer: MediaMuxer? = null
    private var muxerTrackIndex = -1
    private var muxerStarted = false
    private var dvrStartPtsUs = -1L
    private var dvrStartMonoNs = -1L
    private var dvrFile: File? = null
    private var srtWriter: BufferedWriter? = null
    private var srtSeq = 0
    private var lastSrtMs = -1000L
    private val dvrRecording = AtomicBoolean(false)

    fun isRecording(): Boolean = dvrRecording.get()

    fun setSurface(newSurface: Surface?, codecName: String) {
        synchronized(lock) {
            releaseCodecLocked()
            surface = newSurface
            val newMime = if (codecName.equals("h265", ignoreCase = true) || codecName.equals("hevc", ignoreCase = true)) {
                MediaFormat.MIMETYPE_VIDEO_HEVC
            } else {
                MediaFormat.MIMETYPE_VIDEO_AVC
            }
            if (newMime != mimeType) {
                cachedConfigNals.clear()
                mimeType = newMime
            }
            if (newSurface != null && newSurface.isValid) {
                initCodecLocked(newSurface)
            }
        }
    }

    private fun createBestLowLatencyDecoder(mime: String): MediaCodec {
        val list = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        var featureMatch: String? = null
        for (info in list) {
            if (info.isEncoder) continue
            if (!info.supportedTypes.any { it.equals(mime, ignoreCase = true) }) continue
            val nameLower = info.name.lowercase(Locale.US)
            if (nameLower.contains("low_latency")) {
                Log.i(TAG, "Sélection décodeur matériel dédié low_latency : ${info.name}")
                return MediaCodec.createByCodecName(info.name)
            }
            if (featureMatch == null && !nameLower.startsWith("c2.android.") && !nameLower.startsWith("omx.google.")) {
                val caps = try {
                    info.getCapabilitiesForType(mime)
                } catch (_: Exception) {
                    null
                }
                if (caps?.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency) == true) {
                    featureMatch = info.name
                }
            }
        }
        if (featureMatch != null) {
            Log.i(TAG, "Sélection décodeur matériel FEATURE_LowLatency : $featureMatch")
            return MediaCodec.createByCodecName(featureMatch)
        }
        return MediaCodec.createDecoderByType(mime)
    }

    private fun configureDecoder(targetSurface: Surface, useVendorLowLatency: Boolean): MediaCodec {
        val mc = if (useVendorLowLatency) {
            createBestLowLatencyDecoder(mimeType)
        } else {
            MediaCodec.createDecoderByType(mimeType)
        }
        val format = MediaFormat.createVideoFormat(mimeType, 1280, 720).apply {
            setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            setInteger(MediaFormat.KEY_PRIORITY, 0) // Temps réel
            setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
            if (useVendorLowLatency) {
                // Clés matérielles Qualcomm (Snapdragon 8 Gen 1 / Tab S8 Ultra) : zéro buffering + sortie en ordre de décodage
                setInteger("vendor.qti-ext-dec-low-latency.enable", 1)
                setInteger("vendor.qti-ext-dec-picture-order.enable", 1)
            }
        }
        try {
            mc.configure(format, targetSurface, null, 0)
            mc.start()
            return mc
        } catch (e: Exception) {
            try {
                mc.release()
            } catch (_: Exception) {
            }
            throw e
        }
    }

    private fun initCodecLocked(targetSurface: Surface) {
        try {
            val mc = try {
                configureDecoder(targetSurface, useVendorLowLatency = true)
            } catch (e: Exception) {
                Log.w(TAG, "Config vendor low-latency rejetée (${e.message}), repli MediaCodec standard")
                configureDecoder(targetSurface, useVendorLowLatency = false)
            }
            codec = mc
            codecConfigured = true
            awaitingKeyframe = true
            running.set(true)

            // Réinjecter immédiatement SPS/PPS/VPS en cache si disponibles
            for (cfg in cachedConfigNals) {
                queueBufferLocked(mc, cfg, 0L, MediaCodec.BUFFER_FLAG_CODEC_CONFIG)
            }

            drainThread = Thread({ drainLoop(mc) }, "fpv-mediacodec-drain").apply {
                priority = Thread.MAX_PRIORITY
                start()
            }
            Log.i(TAG, "MediaCodec démarré (${mc.name}, $mimeType, Low-Latency + Picture-Order actif)")
        } catch (e: Exception) {
            Log.e(TAG, "Échec initialisation MediaCodec ($mimeType): ${e.message}")
            releaseCodecLocked()
        }
    }

    fun submitNal(data: ByteArray, ptsUs: Long, isKeyframe: Boolean, isCodecConfig: Boolean) {
        synchronized(lock) {
            if (isCodecConfig) {
                if (cachedConfigNals.size >= 4) cachedConfigNals.clear()
                cachedConfigNals.add(data.copyOf())
            }

            // Enregistrement DVR MP4 zéro-CPU
            if (dvrRecording.get()) {
                writeDvrSampleLocked(data, ptsUs, isKeyframe, isCodecConfig)
            }

            val mc = codec ?: return
            if (!codecConfigured) return

            if (awaitingKeyframe && !isCodecConfig && !isKeyframe) {
                return
            }
            if (isKeyframe) {
                awaitingKeyframe = false
            }

            var flags = 0
            if (isCodecConfig) flags = flags or MediaCodec.BUFFER_FLAG_CODEC_CONFIG
            if (isKeyframe) flags = flags or MediaCodec.BUFFER_FLAG_KEY_FRAME

            queueBufferLocked(mc, data, ptsUs, flags)
        }
    }

    private fun queueBufferLocked(mc: MediaCodec, data: ByteArray, ptsUs: Long, flags: Int) {
        try {
            val idx = mc.dequeueInputBuffer(5_000)
            if (idx >= 0) {
                val inputBuf = mc.getInputBuffer(idx) ?: return
                inputBuf.clear()
                if (data.size <= inputBuf.capacity()) {
                    inputBuf.put(data)
                    mc.queueInputBuffer(idx, 0, data.size, ptsUs, flags)
                } else {
                    mc.queueInputBuffer(idx, 0, 0, 0L, 0)
                }
            }
        } catch (e: Exception) {
            Log.w(TAG, "Erreur queueInputBuffer, réarmement décodeur: ${e.message}")
            val surf = surface
            releaseCodecLocked()
            if (surf != null && surf.isValid) {
                initCodecLocked(surf)
            }
        }
    }

    private fun drainLoop(mc: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            try {
                val outIdx = mc.dequeueOutputBuffer(info, 10_000)
                if (outIdx >= 0) {
                    // Présentation immédiate sur le tout prochain VSync 120 Hz (zéro attente PTS)
                    mc.releaseOutputBuffer(outIdx, System.nanoTime())
                }
            } catch (_: IllegalStateException) {
                break
            } catch (e: Exception) {
                Log.w(TAG, "Erreur drainLoop MediaCodec: ${e.message}")
                break
            }
        }
    }

    fun startDvr(): Boolean {
        synchronized(lock) {
            if (dvrRecording.get()) return true
            return try {
                val ts = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())
                val dir = File(context.getExternalFilesDir(Environment.DIRECTORY_MOVIES), "SteamFrameFPV")
                dir.mkdirs()
                val outFile = File(dir, "fpv_$ts.mp4")
                val srtFile = File(dir, "fpv_$ts.srt")
                dvrFile = outFile
                muxer = MediaMuxer(outFile.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
                muxerTrackIndex = -1
                muxerStarted = false
                dvrStartPtsUs = -1L
                srtWriter = BufferedWriter(FileWriter(srtFile))
                srtSeq = 0
                lastSrtMs = -1000L
                dvrRecording.set(true)
                Log.i(TAG, "DVR démarré : ${outFile.absolutePath}")
                true
            } catch (e: Exception) {
                Log.e(TAG, "Échec démarrage DVR : ${e.message}")
                false
            }
        }
    }

    fun pushSrtCaption(caption: String) {
        if (!dvrRecording.get() || caption.isBlank()) return
        synchronized(lock) {
            val w = srtWriter ?: return
            if (dvrStartMonoNs < 0L) return
            val elapsedMs = ((System.nanoTime() - dvrStartMonoNs) / 1_000_000L).coerceAtLeast(0L)
            if (elapsedMs - lastSrtMs < 950L) return
            lastSrtMs = elapsedMs
            srtSeq += 1
            try {
                w.write("$srtSeq\n${formatSrtTs(elapsedMs)} --> ${formatSrtTs(elapsedMs + 1000L)}\n$caption\n\n")
            } catch (_: Exception) {
            }
        }
    }

    fun stopDvr(): String? {
        synchronized(lock) {
            if (!dvrRecording.getAndSet(false)) return null
            val savedPath = dvrFile?.absolutePath
            try {
                if (muxerStarted) {
                    muxer?.stop()
                }
                muxer?.release()
            } catch (e: Exception) {
                Log.w(TAG, "Arrêt MediaMuxer : ${e.message}")
            }
            muxer = null
            muxerStarted = false
            muxerTrackIndex = -1
            try {
                srtWriter?.flush()
                srtWriter?.close()
            } catch (_: Exception) {
            }
            srtWriter = null

            // Publier dans la Galerie Samsung (MediaStore) en arrière-plan (sans bloquer le thread UI)
            val fileToExport = dvrFile
            dvrStartPtsUs = -1L
            dvrStartMonoNs = -1L
            if (fileToExport != null && fileToExport.exists() && fileToExport.length() > 4096) {
                Thread({ exportToGallery(fileToExport) }, "fpv-gallery-export").start()
            }
            return savedPath
        }
    }

    private fun writeDvrSampleLocked(data: ByteArray, ptsUs: Long, isKeyframe: Boolean, isCodecConfig: Boolean) {
        val mx = muxer ?: return
        if (!muxerStarted) {
            if (!isKeyframe || cachedConfigNals.isEmpty()) return
            try {
                val fmt = MediaFormat.createVideoFormat(mimeType, 1920, 1080)
                val csd = ByteArray(cachedConfigNals.sumOf { it.size })
                var pos = 0
                for (c in cachedConfigNals) {
                    System.arraycopy(c, 0, csd, pos, c.size)
                    pos += c.size
                }
                fmt.setByteBuffer("csd-0", ByteBuffer.wrap(csd))
                muxerTrackIndex = mx.addTrack(fmt)
                mx.start()
                muxerStarted = true
                dvrStartPtsUs = ptsUs
                dvrStartMonoNs = System.nanoTime()
            } catch (e: Exception) {
                Log.w(TAG, "Init MediaMuxer track échouée : ${e.message}")
                return
            }
        }
        if (isCodecConfig || muxerTrackIndex < 0) return
        try {
            val info = MediaCodec.BufferInfo().apply {
                offset = 0
                size = data.size
                presentationTimeUs = (ptsUs - dvrStartPtsUs).coerceAtLeast(0L)
                flags = if (isKeyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
            }
            mx.writeSampleData(muxerTrackIndex, ByteBuffer.wrap(data), info)
        } catch (e: Exception) {
            Log.w(TAG, "writeSampleData DVR : ${e.message}")
        }
    }

    private fun exportToGallery(file: File) {
        try {
            val values = ContentValues().apply {
                put(MediaStore.Video.Media.DISPLAY_NAME, file.name)
                put(MediaStore.Video.Media.MIME_TYPE, "video/mp4")
                put(MediaStore.Video.Media.RELATIVE_PATH, "${Environment.DIRECTORY_MOVIES}/SteamFrameFPV")
            }
            val resolver = context.contentResolver
            val uri = resolver.insert(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, values) ?: return
            resolver.openOutputStream(uri)?.use { out ->
                file.inputStream().use { inp -> inp.copyTo(out) }
            }
        } catch (e: Exception) {
            Log.w(TAG, "Export Galerie ignoré : ${e.message}")
        }
    }

    private fun formatSrtTs(ms: Long): String {
        val h = ms / 3_600_000
        val m = (ms % 3_600_000) / 60_000
        val s = (ms % 60_000) / 1_000
        val rem = ms % 1_000
        return String.format(Locale.US, "%02d:%02d:%02d,%03d", h, m, s, rem)
    }

    fun release() {
        stopDvr()
        synchronized(lock) {
            releaseCodecLocked()
            surface = null
        }
    }

    private fun releaseCodecLocked() {
        running.set(false)
        codecConfigured = false
        try {
            codec?.stop()
        } catch (_: Exception) {
        }
        try {
            codec?.release()
        } catch (_: Exception) {
        }
        codec = null
        try {
            drainThread?.join(200)
        } catch (_: Exception) {
        }
        drainThread = null
    }
}
