package com.steamframe.fpv

import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Surface as ComposeSurface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import java.util.Locale

private val HudBg = Color(0x990B1018)
private val HudGreen = Color(0xFF4ADE80)
private val HudAmber = Color(0xFFFBBF24)
private val HudRed = Color(0xFFF87171)
private val HudCyan = Color(0xFF38BDF8)

@Composable
fun CockpitScreen(
    snapshot: FpvSnapshot,
    osdEnabled: Boolean,
    dvrRecording: Boolean,
    codec: String,
    transport: String,
    pingStatus: String,
    onSurfaceReady: (Surface?) -> Unit,
    onToggleDvr: () -> Unit,
    onToggleOsd: () -> Unit,
    onCycleCodec: () -> Unit,
    onCycleTransport: () -> Unit,
    onPingRadxa: () -> Unit,
) {
    var controlsVisible by remember { mutableStateOf(true) }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { controlsVisible = !controlsVisible },
    ) {
        // 1. Surface vidéo plein écran zéro-copie (MediaCodec -> SurfaceView)
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                SurfaceView(ctx).apply {
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) {
                            onSurfaceReady(holder.surface)
                        }

                        override fun surfaceChanged(
                            holder: SurfaceHolder,
                            format: Int,
                            width: Int,
                            height: Int,
                        ) {
                        }

                        override fun surfaceDestroyed(holder: SurfaceHolder) {
                            onSurfaceReady(null)
                        }
                    })
                }
            },
        )

        // 2. Bannière d'attente signal si aucun paquet vidéo reçu
        if (!snapshot.video.signalLive) {
            Box(
                modifier = Modifier
                    .align(Alignment.Center)
                    .background(HudBg, RoundedCornerShape(12.dp))
                    .padding(horizontal = 24.dp, vertical = 14.dp),
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(
                        text = "EN ATTENTE DU FLUX RADXA (UDP :5600 • ${codec.uppercase()} / ${transport.uppercase()})",
                        color = HudAmber,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.Bold,
                        fontFamily = FontFamily.Monospace,
                    )
                    Spacer(Modifier.height(4.dp))
                    Text(
                        text = "Branchez la Radxa Zero 3W en USB-C (usb0 : 192.168.1.1) — Tap écran pour afficher/masquer les contrôles",
                        color = Color(0xFFCBD5E1),
                        fontSize = 13.sp,
                    )
                }
            }
        }

        // 3. Overlay OSD FPV vectoriel net (14,6" Tab S8 Ultra)
        if (osdEnabled) {
            OsdOverlay(
                snapshot = snapshot,
                dvrRecording = dvrRecording,
                modifier = Modifier
                    .fillMaxSize()
                    .padding(18.dp),
            )
        }

        // 4. Barre de contrôles tactiles escamotable en bas
        AnimatedVisibility(
            visible = controlsVisible,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .padding(bottom = 18.dp),
        ) {
            ComposeSurface(
                color = Color(0xCC0F172A),
                shape = RoundedCornerShape(14.dp),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    HudActionButton(
                        label = if (dvrRecording) "⏹ STOP DVR" else "⏺ DVR",
                        containerColor = if (dvrRecording) HudRed else Color(0xFF1E293B),
                        onClick = onToggleDvr,
                    )
                    HudActionButton(
                        label = if (osdEnabled) "OSD: ON" else "OSD: OFF",
                        containerColor = if (osdEnabled) Color(0xFF0F766E) else Color(0xFF1E293B),
                        onClick = onToggleOsd,
                    )
                    HudActionButton(
                        label = "CODEC: ${codec.uppercase()}",
                        containerColor = Color(0xFF1E293B),
                        onClick = onCycleCodec,
                    )
                    HudActionButton(
                        label = "FLUX: ${transport.uppercase()}",
                        containerColor = Color(0xFF1E293B),
                        onClick = onCycleTransport,
                    )
                    HudActionButton(
                        label = "PING RADXA",
                        containerColor = Color(0xFF1D4ED8),
                        onClick = onPingRadxa,
                    )
                    if (pingStatus.isNotBlank()) {
                        Text(
                            text = pingStatus,
                            color = HudCyan,
                            fontSize = 13.sp,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier.padding(horizontal = 6.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun OsdOverlay(
    snapshot: FpvSnapshot,
    dvrRecording: Boolean,
    modifier: Modifier = Modifier,
) {
    val v = snapshot.video
    val t = snapshot.telemetry
    val g = snapshot.g29

    Box(modifier = modifier) {
        // Haut-gauche : Batterie LiPo Auto-détectée
        HudPill(modifier = Modifier.align(Alignment.TopStart)) {
            val battColor = when {
                !t.live -> Color(0xFF94A3B8)
                t.cellV in 0.1f..3.50f -> HudRed
                t.cellV in 3.50f..3.65f -> HudAmber
                else -> HudGreen
            }
            val battText = if (t.live && t.batteryV > 0.5f) {
                if (t.cells > 0) {
                    String.format(Locale.US, "BAT %.2fV (%dS • %.2fV/c)", t.batteryV, t.cells, t.cellV)
                } else {
                    String.format(Locale.US, "BAT %.2fV", t.batteryV)
                }
            } else {
                "BAT --.-V"
            }
            Text(battText, color = battColor, fontWeight = FontWeight.Bold, fontFamily = FontFamily.Monospace, fontSize = 15.sp)
            if (t.flightMode.isNotBlank()) {
                Text("MODE ${t.flightMode}", color = HudCyan, fontFamily = FontFamily.Monospace, fontSize = 13.sp)
            }
        }

        // Haut-centre : Statut Armement / DVR / Toast G29
        Column(
            modifier = Modifier.align(Alignment.TopCenter),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (dvrRecording) {
                    HudPill {
                        Text("● REC", color = HudRed, fontWeight = FontWeight.ExtraBold, fontFamily = FontFamily.Monospace, fontSize = 15.sp)
                    }
                }
                if (g.live) {
                    HudPill {
                        val (armLbl, armCol) = when {
                            g.failsafe -> "FAILSAFE" to HudRed
                            g.armed -> "ARMED" to HudGreen
                            else -> "DISARMED" to HudAmber
                        }
                        Text(armLbl, color = armCol, fontWeight = FontWeight.Bold, fontFamily = FontFamily.Monospace, fontSize = 15.sp)
                    }
                }
            }
            if (g.toast.isNotBlank()) {
                Spacer(Modifier.height(6.dp))
                HudPill {
                    Text(g.toast, color = HudCyan, fontWeight = FontWeight.Bold, fontFamily = FontFamily.Monospace, fontSize = 16.sp)
                }
            }
        }

        // Haut-droite : Métriques Vidéo & Lien Radio ELRS
        HudPill(modifier = Modifier.align(Alignment.TopEnd)) {
            val fpsCol = if (v.signalLive && v.fps >= 45f) HudGreen else HudAmber
            Text(
                text = String.format(Locale.US, "%.0f FPS • %.1fms • %d kbps", v.fps, v.jitterMs, v.bitrateKbps),
                color = fpsCol,
                fontWeight = FontWeight.Bold,
                fontFamily = FontFamily.Monospace,
                fontSize = 15.sp,
            )
            val lqCol = if (t.linkQuality >= 70) HudGreen else if (t.linkQuality >= 50) HudAmber else HudRed
            Text(
                text = if (t.live) "LQ ${t.linkQuality}% • ${t.rssiDbm} dBm • DROP ${v.droppedPackets}" else "LQ --% • DROP ${v.droppedPackets}",
                color = if (t.live) lqCol else Color(0xFF94A3B8),
                fontFamily = FontFamily.Monospace,
                fontSize = 13.sp,
            )
        }

        // Bas-gauche : GPS, Vitesse & Distance Home
        HudPill(modifier = Modifier.align(Alignment.BottomStart).padding(bottom = 58.dp)) {
            val gpsText = if (t.gpsFix) {
                String.format(Locale.US, "GPS %d sats • %.1f km/h • ALT %.0fm", t.sats, t.speedKmh, t.altitudeM)
            } else {
                "GPS ${t.sats} sats (NO FIX)"
            }
            Text(gpsText, color = if (t.gpsFix) Color.White else Color(0xFF94A3B8), fontFamily = FontFamily.Monospace, fontSize = 14.sp)
            if (t.homeDistM >= 0f) {
                Text(
                    text = String.format(Locale.US, "HOME %.0fm • CAP %.0f°", t.homeDistM, t.homeBearingDeg),
                    color = HudCyan,
                    fontWeight = FontWeight.Bold,
                    fontFamily = FontFamily.Monospace,
                    fontSize = 14.sp,
                )
            }
        }

        // Bas-droite : Boîte de vitesses G29 + Pédales
        if (g.live) {
            HudPill(modifier = Modifier.align(Alignment.BottomEnd).padding(bottom = 58.dp)) {
                Text(
                    text = "RAPPORT [${g.gearLabel}] • ${g.source}",
                    color = Color.White,
                    fontWeight = FontWeight.Bold,
                    fontFamily = FontFamily.Monospace,
                    fontSize = 15.sp,
                )
                Text(
                    text = "GAZ ${g.throttlePct}% • FREIN ${g.brakePct}% • DIR ${g.steeringPct}%",
                    color = HudAmber,
                    fontFamily = FontFamily.Monospace,
                    fontSize = 13.sp,
                )
            }
        }
    }
}

@Composable
private fun HudPill(
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    Column(
        modifier = modifier
            .background(HudBg, RoundedCornerShape(10.dp))
            .padding(horizontal = 12.dp, vertical = 7.dp),
    ) {
        content()
    }
}

@Composable
private fun HudActionButton(
    label: String,
    containerColor: Color,
    onClick: () -> Unit,
) {
    Button(
        onClick = onClick,
        colors = ButtonDefaults.buttonColors(containerColor = containerColor, contentColor = Color.White),
        shape = RoundedCornerShape(8.dp),
    ) {
        Text(text = label, fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
    }
}
