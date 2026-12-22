#pragma once

// =========================================================================
// CŒUR 1 : PILE PIO-USB, AUTO-CENTER ET LEDS G29
// =========================================================================
static inline int32_t obtenirDeltaMaxVolant() {
  return (maxDeltaVolant > 0) ? maxDeltaVolant : DELTA_MAX_VOLANT_BRUT;
}

bool envoyerTrameG29_0x30(const uint8_t cmd7[7]) {
  if (!tuh_hid_send_ready(g29_dev_addr, g29_instance)) return false;
  static uint8_t payload63[63];
  memset(payload63, 0, sizeof(payload63));
  memcpy(payload63, cmd7, 7);
  return tuh_hid_send_report(g29_dev_addr, g29_instance, 0x30, payload63, sizeof(payload63));
}

bool envoyerPlageG29(uint16_t angle) {
  const uint8_t cmdRange[7] = {0xF8, 0x81, (uint8_t)(angle & 0xFF), (uint8_t)(angle >> 8), 0x00, 0x00, 0x00};
  return envoyerTrameG29_0x30(cmdRange);
}

bool envoyerRessortG29(uint8_t force) {
  const uint8_t cmdSpring[7] = {0xFE, 0x0D, (uint8_t)(PENTE_RESSORT_G29 & 0x07), (uint8_t)(PENTE_RESSORT_G29 & 0x07), force, 0x00, 0x00};
  return envoyerTrameG29_0x30(cmdSpring);
}

bool envoyerForceG29(uint8_t forceByte) {
  const uint8_t cmdForce[7] = {0x11, 0x00, forceByte, 0x00, 0x00, 0x00, 0x00};
  return envoyerTrameG29_0x30(cmdForce);
}

bool arreterForceG29() {
  const uint8_t cmdStop[7] = {0x13, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00};
  return envoyerTrameG29_0x30(cmdStop);
}

void gererInitMoteurG29() {
  if (!volant_est_pret || etapeInitMoteur >= ETAPES_INIT_FFB_TOTAL) return;
  // Attendre 6s après la connexion USB pour que le G29 ait terminé son calibrage matériel
  if (millis() - momentConnexionUSB_ms < 6000) return;

  switch (etapeInitMoteur) {
    case 0: if (envoyerPlageG29(configSysteme.angleSouhaiteTotal)) etapeInitMoteur++; break;
    case 1: if (envoyerRessortG29(configSysteme.forceRessort))     etapeInitMoteur = ETAPES_INIT_FFB_TOTAL; break;
  }
}

uint8_t calculerMasqueLedG29() {
  uint8_t masqueCible = 0x00;
  uint32_t now = millis();

  // 1. Animation dynamique lors de l'Armement du véhicule (~850 ms)
  // Montée progressive des 5 LEDs (rev-up) puis double flash de confirmation
  uint32_t dtArm = now - momentArmement_ms;
  if (momentArmement_ms > 0 && dtArm < 850) {
    if (dtArm < 80)        masqueCible = 0x01; // 1 LED  (Vert 1)
    else if (dtArm < 160)  masqueCible = 0x03; // 2 LEDs (Vert 1+2)
    else if (dtArm < 240)  masqueCible = 0x07; // 3 LEDs (Jaune 1)
    else if (dtArm < 320)  masqueCible = 0x0F; // 4 LEDs (Jaune 2)
    else if (dtArm < 420)  masqueCible = 0x1F; // 5 LEDs (Rouge max)
    else if (dtArm < 520)  masqueCible = 0x00; // Flash Off
    else if (dtArm < 620)  masqueCible = 0x1F; // Flash On (1)
    else if (dtArm < 720)  masqueCible = 0x00; // Flash Off
    else                   masqueCible = 0x1F; // Flash On (2)
    return masqueCible;
  }

  // 2. Animation rapide lors du Désarmement du véhicule (~250 ms)
  uint32_t dtDesarm = now - momentDesarmement_ms;
  if (momentDesarmement_ms > 0 && dtDesarm < 250) {
    if (dtDesarm < 70)       masqueCible = 0x1F; // 5 LEDs
    else if (dtDesarm < 140) masqueCible = 0x07; // 3 LEDs
    else if (dtDesarm < 200) masqueCible = 0x01; // 1 LED
    else                     masqueCible = 0x00; // Éteint
    return masqueCible;
  }

  // 3. Priorité aux jauges de réglage temporaires (1.5s)
  uint32_t momentVib = momentDernierChangementVib_ms;
  if (momentVib > 0 && (now - momentVib < 1500)) {
    uint8_t v = configSysteme.intensiteVibration;
    if (v >= 90)      masqueCible = 0x1F; // 5 LEDs (90-100%)
    else if (v >= 70) masqueCible = 0x0F; // 4 LEDs (70-80%)
    else if (v >= 50) masqueCible = 0x07; // 3 LEDs (50-60%)
    else if (v >= 30) masqueCible = 0x03; // 2 LEDs (30-40%)
    else if (v >= 10) masqueCible = 0x01; // 1 LED  (10-20%)
    else              masqueCible = 0x00; // 0 LED  (0% / coupé)
  }
  else if (momentDernierChangementDurete_ms > 0 && (now - momentDernierChangementDurete_ms < 1500)) {
    uint8_t f = configSysteme.forceRessort;
    if (f >= 240)      masqueCible = 0x1F; // 5 LEDs (Rouge)
    else if (f >= 180) masqueCible = 0x0F; // 4 LEDs (Jaune haut)
    else if (f >= 120) masqueCible = 0x07; // 3 LEDs (Jaune bas)
    else if (f >= 60)  masqueCible = 0x03; // 2 LEDs (Vert haut)
    else if (f > 0)    masqueCible = 0x01; // 1 LED (Vert bas)
    else               masqueCible = 0x00; // 0 LED (libre)
  } else {
    switch (rapportEngage) {
      case -1: masqueCible = 0x1F; break; // 5 LEDs fixes en marche arriere (pas de spam USB cyclique)
      case  0: masqueCible = 0x00; break;
      case  1: masqueCible = 0x01; break;
      case  2: masqueCible = 0x03; break;
      case  3: masqueCible = 0x07; break;
    }
  }
  if (murActifDroite || murActifGauche) {
    masqueCible = 0x1F; // Allumer les 5 LEDs du volant dès qu'on touche la butée FFB !
  }
  return masqueCible;
}

bool envoyerLedsPendingG29() {
  if (!volant_est_pret || etapeEnvoiLed == 0) return false;
  if (millis() - momentConnexionUSB_ms < 500) return false;

  // Format validé sur G29 PS4 physique :
  // Report ID = 0x30, payload 63 octets débutant par F8 12 <masque> suivi de zéros
  const uint8_t cmdLed[7] = {0xF8, 0x12, (uint8_t)(dernierMasqueLedG29 & 0x1F), 0x00, 0x00, 0x00, 0x00};
  if (envoyerTrameG29_0x30(cmdLed)) {
    statutEnvoiLed = 1;
    etapeEnvoiLed = 0;
    return true;
  }
  return false;
}

void actualiserEtatButee() {
  int32_t posCentre = dernierVolantCentre;
  int32_t deltaMax  = obtenirDeltaMaxVolant();

  if (!murActifDroite) {
    if (posCentre > deltaMax) {
      murActifDroite = true;
    }
  } else if (posCentre <= deltaMax - HYSTERESIS_MUR_BRUT) {
    murActifDroite = false;
  }

  if (!murActifGauche) {
    if (posCentre < -deltaMax) {
      murActifGauche = true;
    }
  } else if (posCentre >= -deltaMax + HYSTERESIS_MUR_BRUT) {
    murActifGauche = false;
  }
}

float calculerForceButee(int32_t posCentre, int32_t deltaMax) {
  // Le G29 en mode PS4 gère matériellement la butée virtuelle via cmdRange pour les plages < 900°.
  // L'injection d'une contre-force constante logicielle entre en conflit direct avec le microcontrôleur du G29.
  if (configSysteme.angleSouhaiteTotal < 900) return 0.0f;
  if (!murActifDroite && !murActifGauche) return 0.0f;

  int32_t depassement = murActifDroite ? (posCentre - deltaMax) : (-deltaMax - posCentre);
  float f = 0.0f;
  if (depassement >= 0) {
    // Dans le mur strict : contre-force ultra-ferme immédiate (115 à 127, soit 90% à 100% du couple max)
    f = constrain(115.0f + (float)depassement * 0.60f, 115.0f, 127.0f);
  } else {
    // Zone d'hystérésis : éjection ferme continue puis décroissance vers 0
    int32_t surplus = HYSTERESIS_MUR_BRUT + depassement;
    f = constrain((float)surplus * (115.0f / (float)HYSTERESIS_MUR_BRUT), 0.0f, 115.0f);
  }
  return murActifDroite ? f : -f;
}

float avancerPhaseSinus(float& phase, float freqHz, float dt_s) {
  constexpr float DEUX_PI = 6.28318530718f;
  phase += DEUX_PI * freqHz * dt_s;
  if (phase >= DEUX_PI) {
    phase = fmodf(phase, DEUX_PI);
  }
  return sinf(phase);
}

void gererVibrationHaptique() {
  if (!volant_est_pret || etapeInitMoteur < ETAPES_INIT_FFB_TOTAL) return;
  if (majRangeRequise || majRessortRequise) return;
  if (etapeEnvoiLed != 0 && (estArme || forceEstAuNeutre)) return;
  if (!tuh_hid_send_ready(g29_dev_addr, g29_instance)) return;

  static uint32_t dernierCalculPhase_us = 0;
  static float phase12 = 0.0f;
  static float phase60 = 0.0f;
  static float phase45 = 0.0f;

  // 1. Si on est dans le mur : le mur actif de blocage est prioritaire absolu
  float forceButee = calculerForceButee(dernierVolantCentre, obtenirDeltaMaxVolant());
  if (forceButee != 0.0f) {
    dernierCalculPhase_us = 0;
    forceEstAuNeutre = false;
    uint8_t forceByte = (uint8_t)constrain((int)(128.0f + forceButee), 0, 255);
    envoyerForceG29(forceByte);
    return;
  }

  // 2. Gestion des vibrations haptiques et retours mécaniques
  uint8_t intensite = configSysteme.intensiteVibration;
  if (sourceActive != SRC_G29 || !estArme || intensite == 0) {
    dernierCalculPhase_us = 0;
    directionDernierChocRapport = 0;
    if (!forceEstAuNeutre) {
      if (arreterForceG29()) {
        forceEstAuNeutre = true;
      }
    }
    return;
  }

  float gainGlobal = (float)intensite / 100.0f;
  uint32_t now = millis();
  uint32_t dtChoc = now - momentDernierChocRapport_ms;

  // Cas A : À-coup sec au passage de rapport (durée 70 ms)
  // Toujours actif lors du changement vers un rapport avant, pour un ressenti mécanique direct aux palettes !
  if (dtChoc < 70 && directionDernierChocRapport != 0) {
    dernierCalculPhase_us = 0;
    forceEstAuNeutre = false;
    static uint32_t dernierMomentChocEnvoye = 0;
    if (momentDernierChocRapport_ms != dernierMomentChocEnvoye) {
      dernierMomentChocEnvoye = momentDernierChocRapport_ms;
      float forceCalc = 128.0f + (float)directionDernierChocRapport * 85.0f * gainGlobal;
      uint8_t forceByte = (uint8_t)constrain((int)forceCalc, 0, 255);
      envoyerForceG29(forceByte);
    }
    return;
  } else {
    directionDernierChocRapport = 0;
  }

  // Silence complet au point mort (0) ou en marche arrière (-1)
  if (rapportEngage <= 0) {
    dernierCalculPhase_us = 0;
    if (!forceEstAuNeutre) {
      if (arreterForceG29()) {
        forceEstAuNeutre = true;
      }
    }
    return;
  }
  forceEstAuNeutre = false;

  uint32_t now_us = micros();
  float dt_s = (dernierCalculPhase_us == 0) ? 0.040f : (float)(now_us - dernierCalculPhase_us) * 1e-6f;
  if (dt_s > 0.08f) dt_s = 0.040f;
  dernierCalculPhase_us = now_us;

  float forceCalc = 128.0f;

  // Cas B : Freinage violent (> 70%) -> vibration ABS à 45 Hz
  if (dernierFreinPct > 70.0f) {
    float absAmp = (dernierFreinPct - 70.0f) * 2.5f * gainGlobal;
    forceCalc = 128.0f + absAmp * avancerPhaseSinus(phase45, 45.0f, dt_s);
  }
  // Cas C : Double-couche haptique (12 Hz grondement/terrain + 60 Hz roulement/vitesse)
  else {
    // 12 Hz : Grondement moteur au ralenti / régime + secousses terrain
    float freq12 = 12.0f + (dernierAccelPct * 0.15f);
    float ampMoteur12 = (14.0f + dernierAccelPct * 0.40f) * gainGlobal;
    float ampTerrain12 = ((float)rugositeTerrainExterne * 0.25f) * gainGlobal;
    float v12 = (ampMoteur12 + ampTerrain12) * avancerPhaseSinus(phase12, freq12, dt_s);

    // 60 Hz : Grain de roulement lié à la vitesse (rapport engagé) et aux gaz
    // Baseline de 8.0f sur les rapports avant pour un retour haptique franc dès le rapport engagé
    float baseVitesse = (rapportEngage > 0) ? 8.0f : 0.0f;
    float ampVitesse60 = (baseVitesse + dernierAccelPct * 0.30f) * (1.0f + (float)rapportEngage * 0.25f) * gainGlobal;
    float ampTerrain60 = ((float)rugositeTerrainExterne * 0.12f) * gainGlobal;
    float v60 = (ampVitesse60 + ampTerrain60) * avancerPhaseSinus(phase60, 60.0f, dt_s);

    forceCalc = 128.0f + v12 + v60;
  }

  uint8_t forceByte = (uint8_t)constrain((int)forceCalc, 0, 255);
  envoyerForceG29(forceByte);
}

void setup1() {
  sleep_ms(100);
  pio_usb_configuration_t pio_cfg = PIO_USB_DEFAULT_CONFIG;
  pio_cfg.pin_dp = HOST_PIN_DP;
  USBHost.configure_pio_usb(0, &pio_cfg);
  USBHost.begin(0);
}

void loop1() {
  __atomic_store_n(&heartbeatCore1_ms, millis(), __ATOMIC_RELEASE);
  __atomic_store_n(&core1Demarre, true, __ATOMIC_RELEASE);
  USBHost.task();

  if (!volant_est_pret) return;

  // Watchdog USB-Host : réarmer la réception dès que l'endpoint IN est disponible
  if (tuh_hid_receive_ready(g29_dev_addr, g29_instance)) {
    tuh_hid_receive_report(g29_dev_addr, g29_instance);
  }

  // 1. Séquence d'initialisation FFB (6s après connexion USB, espacée de 50 ms)
  static uint32_t dernierTickInit = 0;
  if (etapeInitMoteur < ETAPES_INIT_FFB_TOTAL) {
    if (millis() - dernierTickInit >= 50) {
      dernierTickInit = millis();
      gererInitMoteurG29();
    }
    return;
  }

  // 1b. Confirmation tardive à 10 s (si le calibrage mécanique du G29 a dépassé 6 s)
  if (!reinitPlageTardiveFaite && !estArme && (millis() - momentConnexionUSB_ms >= 10000)) {
    reinitPlageTardiveFaite = true;
    majRangeRequise = true;
    majRessortRequise = true;
  }

  // 2. Mise à jour continue de l'état de la butée active (avant LEDs et FFB)
  actualiserEtatButee();

  // 3. Rafraîchissement périodique de la cible LED (40 ms pour fluidité des animations)
  static uint32_t dernierTickLed = 0;
  if (millis() - dernierTickLed >= 40) {
    dernierTickLed = millis();
    uint8_t masqueCible = calculerMasqueLedG29();
    if (masqueCible != dernierMasqueLedG29) {
      dernierMasqueLedG29 = masqueCible;
      etapeEnvoiLed = 1;
    }
  }

  // 4. Envoi immédiat des trames prioritaires dès que le pipe USB est libre (sans bloquer loop1)
  if (__atomic_load_n(&majRangeRequise, __ATOMIC_ACQUIRE)) {
    if (envoyerPlageG29(configSysteme.angleSouhaiteTotal)) {
      __atomic_store_n(&majRangeRequise, false, __ATOMIC_RELEASE);
    }
  }

  if (__atomic_load_n(&majRessortRequise, __ATOMIC_ACQUIRE)) {
    if (envoyerRessortG29(configSysteme.forceRessort)) {
      __atomic_store_n(&majRessortRequise, false, __ATOMIC_RELEASE);
    }
  }

  // Arrêt prioritaire du moteur de vibration dès le désarmement (ou si source externe active),
  // sauf si une butée logicielle (900°) est activement en cours pour éviter le battement à 25 Hz.
  if ((__atomic_load_n(&sourceActive, __ATOMIC_ACQUIRE) != SRC_G29 || !estArme)
      && !murActifDroite && !murActifGauche && !forceEstAuNeutre) {
    if (arreterForceG29()) {
      forceEstAuNeutre = true;
      return;
    }
  }

  if (etapeEnvoiLed != 0) {
    if (envoyerLedsPendingG29()) {
      return; // Laisse 20 ms au G29 pour digérer la commande LED avant le prochain envoi FFB
    }
  }

  // 5. Moteur de vibration haptique & butée active (cadencé à 25 Hz / 40 ms pour préserver la bande passante PIO-USB)
  static uint32_t dernierTickVib = 0;
  if ((millis() - dernierTickVib >= 40) && tuh_hid_send_ready(g29_dev_addr, g29_instance)) {
    dernierTickVib = millis();
    gererVibrationHaptique();
  }
}

void reinitialiserEtatVolant() {
  dernierMasqueLedG29 = 0xFF;
  etapeEnvoiLed = 0;
  etapeInitMoteur = 0;
  reinitPlageTardiveFaite = false;
  statutEnvoiLed = 0;
  rapportEngage = 0;
  estArme = false;
  forceEstAuNeutre = true;
  directionDernierChocRapport = 0;
  murActifDroite = false;
  murActifGauche = false;
  dernierVolantCentre = 0;
  dernierAccelPct = 0.0f;
  dernierFreinPct = 0.0f;
  dernierEmbrayagePct = 0.0f;
  rugositeTerrainExterne = 0;
}

// =========================================================================
// CALLBACKS HID USB HOST (Exécutés sur Core 1)
// =========================================================================
extern "C" {

void tuh_hid_mount_cb(uint8_t dev_addr, uint8_t instance, uint8_t const* desc_report, uint16_t desc_len) {
  (void)desc_report;

  // Filtrage : n'accepter que le G29 en mode PS4, et une seule interface à la fois
  uint16_t vid = 0, pid = 0;
  tuh_vid_pid_get(dev_addr, &vid, &pid);
  if (vid != G29_VID || pid != G29_PID_PS4 || volant_est_pret) {
    rejet_vid = vid;
    rejet_pid = pid;
    logRejetRequis = true;
    return; // Pas de tuh_hid_receive_report() : on ignore ce périphérique
  }

  g29_vid = vid;
  g29_pid = pid;
  g29_dev_addr = dev_addr;
  g29_instance = instance;
  g29_desc_len = desc_len;
  reinitialiserEtatVolant();
  boutonArmDejaEnfonce    = true;   // Ignorer R2 s'il est déjà enfoncé au branchement
  palettePlusDejaEnfoncee = true;   // Exiger relâchement des palettes et molette au boot
  paletteMoinsDejaEnfoncee= true;
  dialPlusDejaEnfonce     = true;
  dialMoinsDejaEnfonce    = true;
  dialEnterDejaEnfonce    = true;
  etatBoutonsCockpitPrec  = 0xFFFF;
  etatDpadPrec            = 0xFF;
  evtBoutonsMasque        = 0;
  cockpitEtatModifie      = true;
  momentConnexionUSB_ms = millis();
  dernierRapportUSB_ms  = millis();
  volant_est_pret = true;
  majLedRequise = true;
  logMountRequis = true;

  tuh_hid_receive_report(dev_addr, instance);
}

void tuh_hid_umount_cb(uint8_t dev_addr, uint8_t instance) {
  // Ignorer la déconnexion d'un autre périphérique que le G29
  if (!volant_est_pret || dev_addr != g29_dev_addr || instance != g29_instance) return;

  volant_est_pret = false;
  g29_vid = 0;
  g29_pid = 0;
  reinitialiserEtatVolant();
  if (sourceActive == SRC_G29) {
    reinitialiserCanauxCRSF();
  }
  majLedRequise = true;
}

void __not_in_flash_func(tuh_hid_report_received_cb)(uint8_t dev_addr, uint8_t instance, uint8_t const* report, uint16_t len) {
  // Ignorer tout rapport ne venant pas du G29, ou n'ayant pas le bon format
  if (dev_addr != g29_dev_addr || instance != g29_instance) {
    return; // Ne pas réarmer la réception d'un périphérique étranger
  }
  if (len < 51 || report[0] != G29_REPORT_ID) {
    compteurRapportsRejetes++;
    dernierRejetLen = len;
    dernierRejetId  = (len > 0) ? report[0] : 0;
    tuh_hid_receive_report(dev_addr, instance);
    return;
  }

  {
    compteurRapportsOK++;

    uint8_t b5 = report[5];
    uint8_t boutonsEpaule = report[6];
    uint8_t b7 = (len > 7) ? report[7] : 0;

    // Détection des boutons libres du G29 pour piloter le Menu VR / casque SteamFrame FPV.
    // Exécutée quelle que soit la source de conduite active (G29 ou Steam Controller) afin de
    // permettre la navigation simultanée dans le menu VR avec les deux périphériques connectés.
    {
      uint16_t btnsActuels = 0;
      if (b5 & BOUTON_CROIX_MASK)              btnsActuels |= EVT_BTN_CROSS;
      if (b5 & BOUTON_ROND_MASK)               btnsActuels |= EVT_BTN_CIRCLE;
      if (b5 & BOUTON_CARRE_MASK)              btnsActuels |= EVT_BTN_SQUARE;
      if (b5 & BOUTON_TRIANGLE_MASK)           btnsActuels |= EVT_BTN_TRIANGLE;
      if (boutonsEpaule & BOUTON_SHARE_MASK)   btnsActuels |= EVT_BTN_SHARE;
      if (boutonsEpaule & BOUTON_OPTIONS_MASK) btnsActuels |= EVT_BTN_OPTIONS;
      if (b7 & BOUTON_PS_MASK_B7)              btnsActuels |= EVT_BTN_PS;
      if (boutonsEpaule & BOUTON_L3_MASK)      btnsActuels |= EVT_BTN_L3;
      if (boutonsEpaule & BOUTON_R3_MASK)      btnsActuels |= EVT_BTN_R3;
      if (boutonsEpaule & PALETTE_MOINS_MASK)  btnsActuels |= EVT_BTN_L1;
      if (boutonsEpaule & PALETTE_PLUS_MASK)   btnsActuels |= EVT_BTN_R1;

      uint8_t dpadActuel = (b5 & DPAD_MASK_B5);
      if (etatDpadPrec != 0xFF && dpadActuel != etatDpadPrec) {
        if (dpadActuel == 0)      btnsActuels |= EVT_BTN_DPAD_UP;
        else if (dpadActuel == 4) btnsActuels |= EVT_BTN_DPAD_DOWN;
        else if (dpadActuel == 6) btnsActuels |= EVT_BTN_DPAD_LEFT;
        else if (dpadActuel == 2) btnsActuels |= EVT_BTN_DPAD_RIGHT;
      }
      etatDpadPrec = dpadActuel;

      uint16_t frontsMontants = btnsActuels & ~etatBoutonsCockpitPrec;
      if (frontsMontants != 0) {
        __atomic_fetch_or(&evtBoutonsMasque, frontsMontants, __ATOMIC_ACQ_REL);
      }
      // Mémorise uniquement les boutons (y compris L1/R1), pas le D-Pad
      etatBoutonsCockpitPrec = btnsActuels & ~(EVT_BTN_DPAD_UP | EVT_BTN_DPAD_DOWN | EVT_BTN_DPAD_LEFT | EVT_BTN_DPAD_RIGHT);
    }

    // Si la source active est la manette externe (Steam Controller), on maintient la liaison USB
    // et la navigation menu ($G29_EVT), mais on ignore les axes/pédales/armement/boîte G29.
    if (sourceActive != SRC_G29) {
      dernierRapportUSB_ms = millis();
      tuh_hid_receive_report(dev_addr, instance);
      return;
    }

    uint16_t volantRaw    = (report[44] << 8) | report[43];
    uint16_t accelRaw     = 65535 - ((report[46] << 8) | report[45]);
    uint16_t freinRaw     = 65535 - ((report[48] << 8) | report[47]);
    uint16_t embrayageRaw = 65535 - ((report[50] << 8) | report[49]);

    // Pourcentages des pédales pour la synthèse haptique et le moniteur cockpit (0.0 à 100.0%)
    dernierAccelPct = (accelRaw > DEADZONE_PEDALE) ? (((float)(accelRaw - DEADZONE_PEDALE) / (float)(65535 - DEADZONE_PEDALE)) * 100.0f) : 0.0f;
    dernierFreinPct = (freinRaw > DEADZONE_PEDALE) ? (((float)(freinRaw - DEADZONE_PEDALE) / (float)(65535 - DEADZONE_PEDALE)) * 100.0f) : 0.0f;
    dernierEmbrayagePct = (embrayageRaw > DEADZONE_PEDALE) ? (((float)(embrayageRaw - DEADZONE_PEDALE) / (float)(65535 - DEADZONE_PEDALE)) * 100.0f) : 0.0f;

    bool pPlusActuel  = (boutonsEpaule & PALETTE_PLUS_MASK);
    bool pMoinsActuel = (boutonsEpaule & PALETTE_MOINS_MASK);
    bool armActuel    = (boutonsEpaule & BOUTON_ARM_MASK);
    bool menuVrActif  = menuVrEstActif();

    // Bascule ARM / DÉSARMÉ sur front montant de R2.
    // Désarmement toujours autorisé ; armement bloqué si Menu VR ouvert, init FFB en cours, rapport != N ou gaz non nuls.
    if (armActuel && !boutonArmDejaEnfonce) {
      if (estArme) {
        estArme = false;
        logArmRequis = -1;
        directionDernierChocRapport = 0;
        rugositeTerrainExterne = 0;
        momentDesarmement_ms = millis();
        momentArmement_ms = 0;
        cockpitEtatModifie = true;
      } else if (menuVrActif) {
        // Sécurité : interdire l'armement tant que le Menu VR est ouvert
      } else if (etapeInitMoteur < ETAPES_INIT_FFB_TOTAL) {
        logArmRequis = 3;
      } else if (rapportEngage == 0 && accelRaw <= DEADZONE_PEDALE) {
        estArme = true;
        logArmRequis = 1;
        momentArmement_ms = millis();
        momentDesarmement_ms = 0;
        cockpitEtatModifie = true;
      } else {
        logArmRequis = 2;
      }
      majLedRequise = true;
      boutonArmDejaEnfonce = true;
    } else if (!armActuel && boutonArmDejaEnfonce) {
      boutonArmDejaEnfonce = false;
    }

    if (pPlusActuel && !palettePlusDejaEnfoncee) {
      // Lorsque le Menu VR est ouvert, R1 navigue dans les onglets et ne passe pas de rapport
      if (!menuVrActif && rapportEngage < 3 && !(rapportEngage < 0 && accelRaw > DEADZONE_PEDALE)) {
        int8_t ancienRapport = rapportEngage;
        rapportEngage++;
        majLedRequise = true;
        cockpitEtatModifie = true;
        if (estArme && ancienRapport >= 0) {
          momentDernierChocRapport_ms = millis();
          directionDernierChocRapport = 1; // À-coup sec vers la droite
        }
      }
      palettePlusDejaEnfoncee = true;
    } else if (!pPlusActuel && palettePlusDejaEnfoncee) {
      palettePlusDejaEnfoncee = false;
    }

    if (pMoinsActuel && !paletteMoinsDejaEnfoncee) {
      // Lorsque le Menu VR est ouvert, L1 navigue dans les onglets et ne rétrograde pas
      if (!menuVrActif && rapportEngage > -1 && !(rapportEngage <= 0 && accelRaw > DEADZONE_PEDALE)) {
        rapportEngage--;
        majLedRequise = true;
        cockpitEtatModifie = true;
        if (estArme && rapportEngage >= 0) {
          momentDernierChocRapport_ms = millis();
          directionDernierChocRapport = -1; // À-coup sec vers la gauche
        }
      }
      paletteMoinsDejaEnfoncee = true;
    } else if (!pMoinsActuel && paletteMoinsDejaEnfoncee) {
      paletteMoinsDejaEnfoncee = false;
    }

    // Réglage FFB à la volée :
    // - Molette rouge (CW/CCW) : Dureté du ressort de centrage (0 à 255)
    // - Boutons [+] / [-]      : Intensité des vibrations haptiques (0 à 100%, 0 = désactivé)
    // Sur G29 en mode PS4 (PID 0xC260), la molette et les boutons +/- sont situés dans report[54].
    // On conserve également report[7] comme solution de secours universelle.
    uint8_t b54 = (len > 54) ? report[54] : 0;

    bool dialPlusActuel  = (b54 & DIAL_CW_MASK_B54)  || (b7 & DIAL_CW_MASK_B7);
    bool dialMoinsActuel = (b54 & DIAL_CCW_MASK_B54) || (b7 & DIAL_CCW_MASK_B7);
    bool dialEnterActuel = (b54 & DIAL_ENTER_MASK_B54) || (b7 & DIAL_ENTER_MASK_B7);

    bool btnPlusActuel   = (b54 & BOUTON_PLUS_MASK_B54)  || (b7 & BOUTON_PLUS_MASK_B7);
    bool btnMoinsActuel  = (b54 & BOUTON_MOINS_MASK_B54) || (b7 & BOUTON_MOINS_MASK_B7);

    // Molette : Dureté du ressort de rappel (FFB)
    if (dialPlusActuel && !dialPlusDejaEnfonce) {
      if (configSysteme.forceRessort <= 245) configSysteme.forceRessort += 10;
      else configSysteme.forceRessort = 255;
      majRessortRequise = true;
      logDureteRequis = true;
      majLedRequise = true;
      cockpitEtatModifie = true;
      momentDernierChangementDurete_ms = millis();
      dialPlusDejaEnfonce = true;
    } else if (!dialPlusActuel && dialPlusDejaEnfonce) {
      dialPlusDejaEnfonce = false;
    }

    if (dialMoinsActuel && !dialMoinsDejaEnfonce) {
      if (configSysteme.forceRessort >= 10) configSysteme.forceRessort -= 10;
      else configSysteme.forceRessort = 0;
      majRessortRequise = true;
      logDureteRequis = true;
      majLedRequise = true;
      cockpitEtatModifie = true;
      momentDernierChangementDurete_ms = millis();
      dialMoinsDejaEnfonce = true;
    } else if (!dialMoinsActuel && dialMoinsDejaEnfonce) {
      dialMoinsDejaEnfonce = false;
    }

    // Bouton [+] : Augmenter les vibrations (+10%)
    if (btnPlusActuel && !btnPlusDejaEnfonce) {
      if (configSysteme.intensiteVibration <= 90) configSysteme.intensiteVibration += 10;
      else configSysteme.intensiteVibration = 100;
      logVibrationRequis = true;
      majLedRequise = true;
      cockpitEtatModifie = true;
      momentDernierChangementVib_ms = millis();
      btnPlusDejaEnfonce = true;
    } else if (!btnPlusActuel && btnPlusDejaEnfonce) {
      btnPlusDejaEnfonce = false;
    }

    // Bouton [-] : Diminuer les vibrations (-10%, jusqu'à 0% = coupé)
    if (btnMoinsActuel && !btnMoinsDejaEnfonce) {
      if (configSysteme.intensiteVibration >= 10) configSysteme.intensiteVibration -= 10;
      else configSysteme.intensiteVibration = 0;
      logVibrationRequis = true;
      majLedRequise = true;
      cockpitEtatModifie = true;
      momentDernierChangementVib_ms = millis();
      btnMoinsDejaEnfonce = true;
    } else if (!btnMoinsActuel && btnMoinsDejaEnfonce) {
      btnMoinsDejaEnfonce = false;
    }

    // Sauvegarde en Flash protégée : nécessite un appui continu de 2 secondes sur Enter
    // véhicule à l'arrêt et désarmé, pour interdire tout gel Flash intempestif en manipulant la molette.
    static uint32_t debutAppuiEnter_ms = 0;
    if (dialEnterActuel) {
      if (debutAppuiEnter_ms == 0) {
        debutAppuiEnter_ms = millis();
      } else if (!estArme && accelRaw <= DEADZONE_PEDALE && (millis() - debutAppuiEnter_ms >= 2000) && !dialEnterDejaEnfonce) {
        demandeSauvegardeEEPROM = true;
        dialEnterDejaEnfonce = true;
      }
    } else {
      debutAppuiEnter_ms = 0;
      dialEnterDejaEnfonce = false;
    }

    int32_t volantCentre = (int32_t)volantRaw - CENTRE_VOLANT_BRUT;
    dernierVolantCentre  = volantCentre;
    int32_t deltaMax     = obtenirDeltaMaxVolant();
    int32_t volantBorne  = constrain(volantCentre, -deltaMax, deltaMax);
    
    float x = (float)volantBorne / (float)deltaMax;
    float expo = configSysteme.expoVolant;
    float y = x * (1.0f - expo + expo * (x * x));
    uint16_t vVolant = constrain((int32_t)(CRSF_VAL_MID - y * (CRSF_VAL_MAX - CRSF_VAL_MID)), CRSF_VAL_MIN, CRSF_VAL_MAX);

    uint16_t vAccel = CRSF_VAL_MID;
    if (estArme && !menuVrActif && accelRaw > DEADZONE_PEDALE) {   // Désarmé ou Menu VR ouvert : gaz coupés quoi qu'il arrive
      if (rapportEngage == -1) {
        vAccel = constrain(map(accelRaw, DEADZONE_PEDALE, 65535, configSysteme.gazArriereMin, configSysteme.gazArriereMax), CRSF_VAL_MIN, CRSF_VAL_MAX);
      } else if (rapportEngage >= 1 && rapportEngage <= 3) {
        uint16_t maxVitesse = configSysteme.gazAvantMax[rapportEngage - 1];
        vAccel = constrain(map(accelRaw, DEADZONE_PEDALE, 65535, configSysteme.gazAvantMin, maxVitesse), CRSF_VAL_MIN, CRSF_VAL_MAX);
      }
    }

    uint16_t vFrein = (freinRaw > DEADZONE_PEDALE)
                      ? constrain(map(freinRaw, DEADZONE_PEDALE, 65535, CRSF_VAL_MID, CRSF_VAL_MAX), CRSF_VAL_MIN, CRSF_VAL_MAX)
                      : CRSF_VAL_MID;

    uint16_t vEmbrayage = (embrayageRaw > DEADZONE_PEDALE)
                          ? constrain(map(embrayageRaw, DEADZONE_PEDALE, 65535, CRSF_VAL_MID, CRSF_VAL_MAX), CRSF_VAL_MIN, CRSF_VAL_MAX)
                          : CRSF_VAL_MID;

    assignerCanalCRSF(configSysteme.volant,    vVolant);
    assignerCanalCRSF(configSysteme.accel,     vAccel);
    assignerCanalCRSF(configSysteme.frein,     vFrein);
    assignerCanalCRSF(configSysteme.embrayage, vEmbrayage);
    crsfChannelStore(CANAL_ARM - 1, __atomic_load_n(&estArme, __ATOMIC_ACQUIRE) ? CRSF_VAL_MAX : CRSF_VAL_MIN);

    // Horodatage APRÈS l'écriture des canaux : à la sortie d'un failsafe, le cœur 0
    // ne peut pas renvoyer d'anciennes valeurs (d'avant la coupure) pendant un paquet.
    dernierRapportUSB_ms = millis();
  }

  tuh_hid_receive_report(dev_addr, instance);
}

} // extern "C"
