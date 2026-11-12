#!/usr/bin/env python3
"""
Test interactif de Force Feedback : Vibrations, Textures de terrain et Rumble pour Logitech G29
Permet de tester différentes fréquences, amplitudes et simulations de terrain accidenté.
"""

import os
import sys
import glob
import time
import math
import select

def find_g29():
    for h in sorted(glob.glob('/dev/hidraw*')):
        uevent = f'/sys/class/hidraw/{os.path.basename(h)}/device/uevent'
        if os.path.exists(uevent):
            try:
                with open(uevent) as f:
                    c = f.read().upper()
                    if '046D:0000C260' in c or '046D:0000C24F' in c or 'LOGITECH' in c:
                        return h
            except Exception:
                pass
    return '/dev/hidraw2'

def send_r30(fd, cmd7):
    """Envoie une trame de 7 octets dans le rapport HID 0x30 (64 octets au total)."""
    payload = bytes([0x30]) + bytes(cmd7) + bytes([0x00] * 56)
    return os.write(fd, payload)

def stop_ffb(fd):
    """Arrête les forces actives et remet le slot 0 au neutre."""
    send_r30(fd, [0x13, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00])  # STOP_FORCE slot 0
    send_r30(fd, [0x11, 0x00, 128,  0x00, 0x00, 0x00, 0x00])  # Force neutre (128)
    # Réactiver le ressort de rappel par défaut (force 140)
    send_r30(fd, [0xFE, 0x0D, 0x07, 0x07, 140, 0x00, 0x00])

def play_vibration(fd, freq_hz, amplitude_0_127, duration_sec, desc=""):
    """
    Génère une oscillation sinusoïdale de force constante autour du neutre (128).
    freq_hz : Fréquence de la vibration en Hertz (ex: 15 à 60 Hz).
    amplitude_0_127 : Force de la vibration (1 à 127).
    """
    if desc:
        print(f"  ▶ {desc} (f = {freq_hz} Hz, amplitude = {amplitude_0_127}/127, durée = {duration_sec}s)")
    
    t_start = time.time()
    dt_target = 0.008  # Cadence d'envoi USB à ~125 Hz
    
    while True:
        t = time.time() - t_start
        if t >= duration_sec:
            break
            
        # Valeur centrée sur 128 (0 = plein gauche, 128 = neutre, 255 = plein droite)
        force = int(128 + amplitude_0_127 * math.sin(2.0 * math.pi * freq_hz * t))
        force = max(0, min(255, force))
        
        send_r30(fd, [0x11, 0x00, force, 0x00, 0x00, 0x00, 0x00])
        time.sleep(dt_target)
        
    stop_ffb(fd)

def test_frequences(fd):
    print("\n=== TEST 1 : COMPARAISON DES FRÉQUENCES DE VIBRATION ===")
    print("Pose tes mains sur le volant pour ressentir la texture...")
    time.sleep(1)
    
    samples = [
        (12, 60, 2.0, "12 Hz : Grondement sourd / Régime moteur au ralenti"),
        (25, 75, 2.0, "25 Hz : Gravier / Piste en terre battue"),
        (40, 80, 2.0, "40 Hz : Pavés / Tôle ondulée / Vibreur de circuit"),
        (60, 90, 2.0, "60 Hz : Vibration aiguë / Micro-aspérités du bitume"),
    ]
    
    for freq, amp, dur, desc in samples:
        play_vibration(fd, freq, amp, dur, desc)
        time.sleep(0.5)

def test_amplitudes(fd):
    print("\n=== TEST 2 : GRADATION D'INTENSITÉ (À 30 Hz) ===")
    time.sleep(1)
    
    intensites = [
        (30, 25,  1.5, "Intensité Faible  (20%) : Léger frémissement"),
        (30, 60,  1.5, "Intensité Moyenne (50%) : Route accidentée"),
        (30, 95,  1.5, "Intensité Forte   (75%) : Gros cailloux / Ornières"),
        (30, 125, 1.5, "Intensité Maximale(100%): Terrain très cassant"),
    ]
    
    for freq, amp, dur, desc in intensites:
        play_vibration(fd, freq, amp, dur, desc)
        time.sleep(0.5)

def test_simulation_terrain(fd):
    print("\n=== TEST 3 : PARCOURS DE TERRAIN PROGRESSIF ===")
    print("Ce test simule un véhicule qui traverse différents types de sols :")
    time.sleep(1)
    
    sections = [
        ("1. Asphalte lisse", 0, 0, 2.0),
        ("2. Transition sur gravier fin", 35, 30, 2.0),
        ("3. Piste en terre avec trous et bosses", 22, 85, 3.0),
        ("4. Zone de gros franchissement / Cailloux", 15, 120, 2.5),
        ("5. Retour sur route goudronnée", 0, 0, 1.5),
    ]
    
    for nom, freq, amp, duree in sections:
        print(f"  🚗 Section : {nom}...")
        if amp == 0:
            stop_ffb(fd)
            time.sleep(duree)
        else:
            play_vibration(fd, freq, amp, duree)

def test_chocs_ponctuels(fd):
    print("\n=== TEST 4 : CHOCS SOUDAINS (Nids-de-poule & Pierres) ===")
    print("Simule une roue gauche ou droite qui heurte un obstacle franc...")
    time.sleep(1)
    
    for i in range(3):
        # Pause de roulage calme
        stop_ffb(fd)
        time.sleep(0.8)
        
        # Choc à gauche ou à droite
        direction = "GAUCHE" if i % 2 == 0 else "DROITE"
        force_choc = 20 if direction == "GAUCHE" else 235
        print(f"  💥 CHOC ROUE {direction} !")
        
        # Impulsion très brève et forte (50 ms)
        for _ in range(5):
            send_r30(fd, [0x11, 0x00, force_choc, 0x00, 0x00, 0x00, 0x00])
            time.sleep(0.01)
            
        # Rebond opposé amorti (40 ms)
        force_rebond = 170 if direction == "GAUCHE" else 85
        for _ in range(4):
            send_r30(fd, [0x11, 0x00, force_rebond, 0x00, 0x00, 0x00, 0x00])
            time.sleep(0.01)
            
        stop_ffb(fd)

def test_mix_12_60(fd):
    print("\n=== TEST 6 : MIX DOUBLE-COUCHE HAPTIQUE (12 Hz + 60 Hz) ===")
    print("Compare les deux fréquences isolées puis leur superposition simultanée :")
    time.sleep(1)

    print("  1/4 : 12 Hz seul (Gros grondement / secousses mécaniques)...")
    play_vibration(fd, 12, 65, 2.0)
    time.sleep(0.5)

    print("  2/4 : 60 Hz seul (Texture de surface / grain du bitume)...")
    play_vibration(fd, 60, 65, 2.0)
    time.sleep(0.5)

    print("  3/4 : SUPERPOSITION 12 Hz + 60 Hz (Double texture simultanée)...")
    t_start = time.time()
    while time.time() - t_start < 3.0:
        t = time.time() - t_start
        # 12 Hz donne l'amplitude de fond, 60 Hz superpose le grain de surface
        v12 = 45.0 * math.sin(2.0 * math.pi * 12.0 * t)
        v60 = 35.0 * math.sin(2.0 * math.pi * 60.0 * t)
        force = int(128 + v12 + v60)
        force = max(0, min(255, force))
        send_r30(fd, [0x11, 0x00, force, 0x00, 0x00, 0x00, 0x00])
        time.sleep(0.008)
    stop_ffb(fd)
    time.sleep(0.5)

    print("  4/4 : SIMULATION TOUT-TERRAIN DYNAMIQUE...")
    print("        (Fond de roulement 60 Hz continu + bouffées de 12 Hz sur les ornières)")
    t_start = time.time()
    while time.time() - t_start < 4.0:
        t = time.time() - t_start
        # Enveloppe d'ornières toutes les 0.8s
        choc_orniere = math.sin(2.0 * math.pi * 1.25 * t)
        amp12 = 70.0 if choc_orniere > 0.4 else 15.0
        
        v12 = amp12 * math.sin(2.0 * math.pi * 12.0 * t)
        v60 = 30.0 * math.sin(2.0 * math.pi * 60.0 * t)
        force = int(128 + v12 + v60)
        force = max(0, min(255, force))
        send_r30(fd, [0x11, 0x00, force, 0x00, 0x00, 0x00, 0x00])
        time.sleep(0.008)
    stop_ffb(fd)

def test_interactif_pedales(fd):
    print("\n=== TEST 5 : SIMULATEUR INTERACTIF EN DIRECT (PÉDALES & VOLANT) ===")
    print("Prends le volant et appuie sur les pédales :")
    print("  - ACCÉLÉRATEUR : Augmente le régime moteur (fréquence + rumble)")
    print("  - FREIN FORT   : Déclenche la vibration d'ABS / blocage de roue")
    print("  - PALETTES +/- : Secousse mécanique de passage de rapport")
    print("  - [Ctrl + C]   : Quitter le simulateur")
    print("\nInitialisation en cours...")
    
    # Assurer le recentrage et la butée 180°
    send_r30(fd, [0xF8, 0x81, 0xB4, 0x00, 0x00, 0x00, 0x00]) # Range 180°
    send_r30(fd, [0xFE, 0x0D, 0x07, 0x07, 130,  0x00, 0x00]) # Ressort
    
    rapport = 1
    palette_plus_prev = False
    palette_moins_prev = False
    choc_rapport_timer = 0
    choc_direction = 1
    
    t_start = time.time()
    
    try:
        while True:
            # 1. Lecture non bloquante des rapports HID du G29
            r, _, _ = select.select([fd], [], [], 0.008)
            accel_pct = 0.0
            frein_pct = 0.0
            p_plus = False
            p_moins = False
            
            if r:
                data = os.read(fd, 64)
                if len(data) >= 51 and data[0] == 0x01:
                    accel_raw = 65535 - (data[45] | (data[46] << 8))
                    frein_raw = 65535 - (data[47] | (data[48] << 8))
                    accel_pct = max(0.0, min(100.0, (accel_raw / 65535.0) * 100.0))
                    frein_pct = max(0.0, min(100.0, (frein_raw / 65535.0) * 100.0))
                    
                    b6 = data[6]
                    p_moins = bool(b6 & 0x01)
                    p_plus  = bool(b6 & 0x02)
            
            # Gestion des passages de vitesses
            if p_plus and not palette_plus_prev:
                if rapport < 4: rapport += 1
                choc_rapport_timer = time.time()
                choc_direction = 1
            if p_moins and not palette_moins_prev:
                if rapport > 1: rapport -= 1
                choc_rapport_timer = time.time()
                choc_direction = -1
                
            palette_plus_prev = p_plus
            palette_moins_prev = p_moins
            
            # 2. Calcul du retour de force (FFB) en fonction de l'état
            now = time.time()
            force_calc = 128
            
            # Cas A : À-coup sec au passage de rapport (durée 70 ms)
            if now - choc_rapport_timer < 0.07:
                force_calc = 128 + choc_direction * 90
            
            # Cas B : Freinage violent (> 70%) -> Vibration ABS rapide
            elif frein_pct > 70.0:
                abs_amp = int((frein_pct - 70.0) * 3.0)
                force_calc = int(128 + abs_amp * math.sin(2.0 * math.pi * 45.0 * now))
                
            # Cas C : Régime moteur lié à l'accélérateur et au rapport (Mix 12 Hz + 60 Hz)
            else:
                # 12 Hz : Grondement moteur qui monte légèrement en fréquence et amplitude avec les gaz
                freq_moteur = 12.0 + (accel_pct * 0.15)
                amp_moteur  = 15.0 + (accel_pct * 0.45)
                v_moteur    = amp_moteur * math.sin(2.0 * math.pi * freq_moteur * now)
                
                # 60 Hz : Grain de roulement et vibration mécanique qui augmente avec la vitesse
                amp_vitesse = (accel_pct * 0.35) * (1.0 + (rapport - 1) * 0.25)
                v_roulement = amp_vitesse * math.sin(2.0 * math.pi * 60.0 * now)
                
                force_calc = int(128 + v_moteur + v_roulement)
            
            force_calc = max(0, min(255, force_calc))
            send_r30(fd, [0x11, 0x00, force_calc, 0x00, 0x00, 0x00, 0x00])
            
            # Affichage console synthétique toutes les 150 ms
            if int(now * 6) != int((now - 0.008) * 6):
                barre_gaz = "█" * int(accel_pct / 5) + "-" * (20 - int(accel_pct / 5))
                barre_frein = "█" * int(frein_pct / 5) + "-" * (20 - int(frein_pct / 5))
                sys.stdout.write(f"\r[VITESSE: {rapport}] Gaz: [{barre_gaz}] Frein: [{barre_frein}] FFB: {force_calc:3d}   ")
                sys.stdout.flush()
                
    except KeyboardInterrupt:
        print("\n\nArrêt du simulateur interactif.")
    finally:
        stop_ffb(fd)

def main():
    dev = find_g29()
    print(f"============================================================")
    print(f"  TEST FORCE FEEDBACK : VIBRATIONS & RUGOSITÉ G29 ({dev})   ")
    print(f"============================================================")
    
    try:
        fd = os.open(dev, os.O_RDWR)
    except Exception as e:
        print(f"Erreur d'ouverture du périphérique {dev} : {e}")
        print("Vérifie les permissions (ex: sudo ou groupe input/plugdev).")
        sys.exit(1)
        
    menu = {
        "1": ("Tester les différentes fréquences (12 Hz à 60 Hz)", test_frequences),
        "2": ("Tester les différentes intensités (20% à 100%)", test_amplitudes),
        "3": ("Simulation complète de terrain (Asphalte -> Terre -> Cailloux)", test_simulation_terrain),
        "4": ("Simulation de chocs soudains (Trous & Cailloux isolés)", test_chocs_ponctuels),
        "5": ("SIMULATEUR COMPLET EN DIRECT (Moteur, Pédales, Boîte & ABS)", test_interactif_pedales),
        "6": ("TEST DOUBLE-COUCHE HAPTIQUE (Superposition 12 Hz + 60 Hz)", test_mix_12_60),
        "0": ("Remettre à zéro (Arrêt FFB et recentrage par défaut)", stop_ffb),
    }
    
    if len(sys.argv) > 1:
        choix = sys.argv[1].strip()
        if choix in menu:
            desc, action = menu[choix]
            print(f"\n▶ Exécution : {desc}")
            action(fd)
            stop_ffb(fd)
            os.close(fd)
            return
            
    try:
        while True:
            print("\nChoisis un test à lancer :")
            for k, (desc, _) in menu.items():
                print(f"  [{k}] {desc}")
            print("  [Q] Quitter")
            
            choix = input("\nTon choix : ").strip().upper()
            if choix in ('Q', 'QUIT'):
                break
            if choix in menu:
                desc, action = menu[choix]
                action(fd)
                stop_ffb(fd)
            else:
                print("Choix invalide.")
    except KeyboardInterrupt:
        print("\nInterruption.")
    finally:
        stop_ffb(fd)
        os.close(fd)
        print("Fin du programme. G29 remis au neutre.")

if __name__ == '__main__':
    main()
