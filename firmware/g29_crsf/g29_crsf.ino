#include "config_state.h"
#include "cli_serial.h"
#include "crsf_protocol.h"
#include "g29_hid.h"

// =========================================================================
// CŒUR 0 : Initialisation, CRSF 166Hz, Série, EEPROM et LED RGB
// =========================================================================
void setup() {
  Serial.begin(115200);
  EEPROM.begin(EEPROM_SIZE);

  rgb_led.begin();
  rgb_led.setBrightness(50);
  actualiserLED();

  delay(500); 
  chargerConfiguration();

  Serial1.setTX(0);
  Serial1.setRX(1);
  Serial1.setFIFOSize(256);
  Serial1.begin(420000); 

  Serial2.setTX(PIN_UART_BRIDGE_TX);
  Serial2.setRX(PIN_UART_BRIDGE_RX);
  Serial2.setFIFOSize(512);
  Serial2.begin(UART_BRIDGE_BAUD);

  Serial.println("\n--- WAVESHARE RP2350-USB-A PRETE ---");
  afficherConfiguration();

  momentDemarrageCore0_ms = millis();

  // Watchdog matériel : reboot si loop() ne le nourrit plus pendant WATCHDOG_TIMEOUT_MS
  if (watchdog_caused_reboot()) {
    Serial.println("!! [WATCHDOG] Redemarrage suite a un blocage !!");
  }
  rp2040.wdt_begin(WATCHDOG_TIMEOUT_MS);
}

void loop() {
  // Watchdog dual-core : ne réarmer le watchdog matériel que si le Cœur 1 est vivant (ou dans la grâce boot 5 s)
  if (coeur1EstSain(millis())) {
    rp2040.wdt_reset();
  }
  verifierCommandesSerie();
  gererTimeoutHeadTracking();
  gererTimeoutRcExterne();
  traiterTelemetrieCRSF();
  gererSortieCockpit();

  static int8_t dernierRapportLog = 0xFF;
  static uint32_t dernierTickAnimNeo_ms = 0;
  bool enAnimationArm = (momentArmement_ms > 0 && (millis() - momentArmement_ms < 850)) ||
                        (momentDesarmement_ms > 0 && (millis() - momentDesarmement_ms < 250));

  if (__atomic_exchange_n(&majLedRequise, false, __ATOMIC_ACQ_REL)
      || (enAnimationArm && (millis() - dernierTickAnimNeo_ms >= 50))) {
    dernierTickAnimNeo_ms = millis();
    actualiserLED();
    int8_t rap = rapportActuel();
    if (rap != dernierRapportLog) {
      dernierRapportLog = rap;
      Serial.printf("[BOITE] Rapport engage : %d (%s)\n", rap, (sourceActive == SRC_EXT) ? "EXT" : "G29");
    }
  }

  if (logMountRequis) {
    logMountRequis = false;
    Serial.printf("[USB HOST] G29 detecte ! VID=%04X, PID=%04X, dev=%d, inst=%d, desc_len=%d\n", 
                  g29_vid, g29_pid, g29_dev_addr, g29_instance, g29_desc_len);
  }

  if (logRejetRequis) {
    logRejetRequis = false;
    Serial.printf("[USB HOST] Peripherique ignore (VID=%04X, PID=%04X) : pas un G29 en mode PS4\n",
                  rejet_vid, rejet_pid);
  }

  int8_t evtArm = logArmRequis;
  if (evtArm != 0) {
    logArmRequis = 0;
    if (evtArm == 1)       Serial.println(">> [ARM] ARME (R2)");
    else if (evtArm == -1) Serial.println(">> [ARM] DESARME");
    else if (evtArm == 3)  Serial.println("!! [ARM] Refuse : initialisation FFB du G29 en cours (patienter) !!");
    else                   Serial.println("!! [ARM] Refuse : passer au point mort (N) et relacher l'accelerateur !!");
  }

  if (logDureteRequis) {
    logDureteRequis = false;
    Serial.printf(">> [DURETE G29] Force ressort : %d / 255 (%d%%)\n", 
                  configSysteme.forceRessort, (configSysteme.forceRessort * 100) / 255);
  }

  if (logVibrationRequis) {
    logVibrationRequis = false;
    if (configSysteme.intensiteVibration == 0) {
      Serial.println(">> [VIBRATIONS] Desactivees (0%)");
    } else {
      Serial.printf(">> [VIBRATIONS] Intensite reglee a %d%%\n", configSysteme.intensiteVibration);
    }
  }

  // Sauvegarde différée suite à une commande série (D= / T=) passée pendant la conduite
  if (!estActuellementArme() && sauvegardeDifferee) {
    sauvegardeDifferee = false;
    sauvegarderConfiguration();
  }

  // Sauvegarde manuelle sur appui du bouton central Enter de la molette
  // (interdite en conduite armée pour éviter un gel Flash)
  if (demandeSauvegardeEEPROM) {
    demandeSauvegardeEEPROM = false;
    if (estActuellementArme()) {
      Serial.println(F("!! Sauvegarde Flash refusee pendant la conduite (desarmer d'abord) !!"));
    } else {
      momentDernierChangementDurete_ms = 0;
      sauvegardeDifferee = false;
      sauvegarderConfiguration();
    }
  }

  static uint32_t dernierHeartbeat = 0;
  static uint32_t dernierCompteOK = 0;
  if (millis() - dernierHeartbeat >= 2000) {
    uint32_t dt = millis() - dernierHeartbeat;
    dernierHeartbeat = millis();
    uint32_t compteOK = compteurRapportsOK;
    uint32_t rapportsParSec = ((compteOK - dernierCompteOK) * 1000UL) / (dt ? dt : 1);
    dernierCompteOK = compteOK;
    Serial.printf("[ETAT] SRC=%s | G29_Pret=%d (PID=%04X) | ExtRC=%d | InitFFB=%d/%d | Durete=%d/255 | Vib=%d%% | Rugosite=%d | Plage=%d deg | Rapport=%d | Arme=%d | Statut_LED=%d | USB=%lu rap/s | Rejetes=%lu (L=%d,ID=%02X) | Failsafe=%d\n",
                  (sourceActive == SRC_EXT) ? "EXT" : "G29",
                  volant_est_pret, g29_pid, extRcActif, etapeInitMoteur, ETAPES_INIT_FFB_TOTAL, configSysteme.forceRessort,
                  configSysteme.intensiteVibration, rugositeTerrainExterne, configSysteme.angleSouhaiteTotal,
                  rapportActuel(), estActuellementArme(), statutEnvoiLed,
                  (unsigned long)rapportsParSec, (unsigned long)compteurRapportsRejetes,
                  dernierRejetLen, dernierRejetId, failsafeActif);
  }

  // Transmission CRSF précise à 166.67 Hz (toutes les 6000 µs sans dérive ni burst)
  static uint32_t dernier_envoi_us = 0;
  if (dernier_envoi_us == 0) {
    dernier_envoi_us = micros();
  }
  uint32_t now_us = micros();
  if (now_us - dernier_envoi_us >= 6000) {
    if (now_us - dernier_envoi_us >= 12000) {
      dernier_envoi_us = now_us;
    } else {
      dernier_envoi_us += 6000;
    }
    envoyer_paquet_crsf(evaluerFailsafe());
  }
}

