use clap::Parser;

#[derive(Parser, Debug, Clone)]
#[command(author, version, about)]
pub struct AppConfig {
    /// Mode d'acquisition vidéo USB depuis le VRX Radxa Zero 3W :
    /// "rndis" (Câble USB-C OTG direct -> flux RTP UDP :5600) ou "uvc" (Mini-HDMI -> Carte capture USB /dev/video0)
    #[arg(long, default_value = "rndis")]
    pub usb_video_mode: String,

    /// Périphérique V4L2 si usb_video_mode = "uvc" (carte d'acquisition Mini-HDMI vers USB-C)
    #[arg(long, default_value = "/dev/video0")]
    pub uvc_device: String,

    /// Adresse IP d'écoute de l'interface USB RNDIS (0.0.0.0 écoute sur usb0 et toutes les interfaces)
    #[arg(long, default_value = "0.0.0.0")]
    pub usb_bind_ip: String,

    /// Adresse IP de la carte Radxa Zero 3W (VRX OpenIPC) sur le réseau USB OTG
    #[arg(long, default_value = "192.168.1.1")]
    pub radxa_vrx_ip: String,

    /// Canal 5.8 GHz du récepteur RTL8812EU (Défaut usine Sphere Link : 161)
    #[arg(long, default_value_t = 161)]
    pub wifi_channel: u16,

    /// Profil de résolution/FPS du VRX Sphere Link ("720p60", "1080p60", "1080p90", "720p120")
    #[arg(long, default_value = "720p60")]
    pub vrx_video_profile: String,

    /// Port UDP du flux RTP OpenIPC envoyé par le VRX Eachine Sphere Link
    #[arg(long, default_value_t = 5600)]
    pub video_udp_port: u16,

    /// Activer ou désactiver la réception de télémétrie UDP et l'incrustation OSD (ON/OFF)
    #[arg(long, default_value_t = false)]
    pub telemetry_enabled: bool,

    /// Port UDP d'écoute pour la télémétrie MAVLink / CRSF (OSD)
    #[arg(long, default_value_t = 14551)]
    pub telemetry_udp_port: u16,

    /// Activer la passerelle Wi-Fi UDP du volant Logitech G29 (g29_crsf)
    #[arg(long, default_value_t = true)]
    pub g29_enabled: bool,

    /// Port UDP d'écoute pour la télémétrie et les boutons du volant G29
    #[arg(long, default_value_t = 14552)]
    pub g29_udp_port: u16,

    /// Source active de pilotage : "g29" (Volant Logitech G29) ou "steam" (Steam Controller via PC/Steam Frame)
    #[arg(long, default_value = "g29")]
    pub control_source: String,

    /// Périphérique evdev explicite pour le Steam Controller (vide = détection automatique)
    #[arg(long, default_value = "")]
    pub controller_device: String,

    /// Expo de direction du Steam Controller (0.0 = linéaire, 0.25 = doux au centre, max 0.8)
    #[arg(long, default_value_t = 0.25)]
    pub controller_expo: f32,

    /// Zone morte du stick gauche du Steam Controller (0.0..0.45)
    #[arg(long, default_value_t = 0.08)]
    pub controller_deadzone: f32,

    /// Inverser le sens de direction du Steam Controller
    #[arg(long, default_value_t = false)]
    pub controller_invert_steering: bool,

    /// Intensité des vibrations haptiques du Steam Controller (0 = désactivé, 1..=100%)
    #[arg(long, default_value_t = 100)]
    pub controller_vibration: u8,

    /// Seuil CRSF de démarrage des gaz en marche avant (1ère, 2ème, 3ème)
    #[arg(long, default_value_t = 1065)]
    pub gaz_avant_min: u16,

    /// Plafond CRSF de la 1ère vitesse (Manœuvre)
    #[arg(long, default_value_t = 1100)]
    pub gear_1_max: u16,

    /// Plafond CRSF de la 2ème vitesse (Normale)
    #[arg(long, default_value_t = 1150)]
    pub gear_2_max: u16,

    /// Plafond CRSF de la 3ème vitesse (Rapide)
    #[arg(long, default_value_t = 1220)]
    pub gear_3_max: u16,

    /// Seuil CRSF de démarrage des gaz en marche arrière (R)
    #[arg(long, default_value_t = 905)]
    pub gaz_arriere_min: u16,

    /// Plafond CRSF de la marche arrière (R)
    #[arg(long, default_value_t = 800)]
    pub gear_reverse_max: u16,

    /// Codec vidéo reçu depuis le VRX OpenIPC / Ruby ("h264" ou "h265")
    #[arg(long, default_value = "h264")]
    pub codec: String,

    /// Format de transport du flux vidéo UDP : "raw" (flux NAL direct Ruby FPV / OpenIPC) ou "rtp" (flux RTP standard)
    #[arg(long, default_value = "raw")]
    pub stream_transport: String,

    /// Mode de projection VR : "dome" (Sphérique 140° Equirect2), "cylinder" (Incurvé 140°), ou "flat" (Quad plat)
    #[arg(long, default_value = "dome")]
    pub projection_mode: String,

    /// Champ de vision horizontal (FOV en degrés) de la caméra Eachine Sphere Link
    #[arg(long, default_value_t = 140.0)]
    pub camera_fov_deg: f32,

    /// Coefficient de correction radiale k1 de la lentille M12 140° (0.0 = désactivé, ex: -0.14)
    #[arg(long, default_value_t = -0.14, allow_hyphen_values = true)]
    pub lens_k1: f32,

    /// Coefficient de correction radiale k2 de la lentille M12 140°
    #[arg(long, default_value_t = 0.03, allow_hyphen_values = true)]
    pub lens_k2: f32,

    /// Largeur de la texture swapchain OpenXR (résolution vidéo cible)
    #[arg(long, default_value_t = 1280)]
    pub video_width: u32,

    /// Hauteur de la texture swapchain OpenXR (résolution vidéo cible)
    #[arg(long, default_value_t = 720)]
    pub video_height: u32,

    /// Rayon du dôme / cylindre ou distance virtuelle de l'écran FPV devant les yeux en mètres
    #[arg(long, default_value_t = 1.6)]
    pub screen_distance_m: f32,

    /// Largeur virtuelle de l'écran FPV en mètres (utilisé en mode flat/quad)
    #[arg(long, default_value_t = 3.2)]
    pub screen_width_m: f32,

    /// Activer ou désactiver l'émetteur Head-Tracking vers le RadioMaster Nomad (ON/OFF)
    #[arg(long, default_value_t = false)]
    pub head_tracking_enabled: bool,

    /// Moteur d'interface graphique : "gpui" (GPU-accéléré moderne Tailwind) ou "egui" (classique)
    #[arg(long, default_value = "gpui")]
    pub gui_engine: String,

    /// Adresse IP du pont unifié G29/Radxa (192.168.1.1) ou du Backpack Wi-Fi Nomad (10.0.0.1)
    #[arg(long, default_value = "192.168.1.1")]
    pub nomad_ip: String,

    /// Port UDP cible du Head-Tracking (14552 = pont unifié Radxa/G29, 14550 = Backpack Nomad)
    #[arg(long, default_value_t = 14552)]
    pub nomad_port: u16,

    /// Protocole Head-Tracking / Données : "g29" (pont unifié $HT), "msp", "crsf" ou "mavlink"
    #[arg(long, default_value = "g29")]
    pub ht_protocol: String,

    /// Angle maximal Pan (Lacet/Yaw) en degrés correspondant à la course complète servo (172..1811 CRSF)
    #[arg(long, default_value_t = 90.0)]
    pub max_pan_deg: f32,

    /// Angle maximal Tilt (Tangage/Pitch) en degrés
    #[arg(long, default_value_t = 60.0)]
    pub max_tilt_deg: f32,

    /// Angle maximal Roll (Roulis) en degrés
    #[arg(long, default_value_t = 45.0)]
    pub max_roll_deg: f32,

    /// Forcer le mode sans affichage VR (Headless) uniquement pour tester le Head-Tracking
    #[arg(long, default_value_t = false)]
    pub headless: bool,

    /// Dossier d'enregistrement des vidéos DVR (ex: "recordings/")
    #[arg(long, default_value = "recordings")]
    pub dvr_dir: String,

    /// Format de conteneur DVR : "mkv" (Matroska résistant aux coupures) ou "mp4"
    #[arg(long, default_value = "mkv")]
    pub dvr_format: String,

    /// Mode d'enregistrement DVR : "copy" (flux H.264/H.265 direct 0% CPU) ou "composited" (avec OSD incrusté)
    #[arg(long, default_value = "copy")]
    pub dvr_mode: String,

    /// Désactiver l'interface graphique de monitoring (lancer directement en ligne de commande)
    #[arg(long, default_value_t = false)]
    pub no_gui: bool,

    /// Chemin du fichier journal d'erreurs et de diagnostic
    #[arg(long, default_value = "steamframe_fpv.log")]
    pub log_file: String,
}
