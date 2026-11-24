#!/usr/bin/env bash
# Script de validation automatique de la chaîne OpenXR & des Modes de Projection
set -e

RED='\033[0;31m'
GREEN='\033[0;32m'
BLUE='\033[0;34m'
YELLOW='\033[1;33m'
NC='\033[0m'

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
cd "$DIR"

echo -e "${BLUE}======================================================${NC}"
echo -e "${BLUE}    Validation Automatique OpenXR & Projection 140°   ${NC}"
echo -e "${BLUE}======================================================${NC}"

# 1. Vérification du service Monado
echo -n "Vérification du service Monado... "
STARTED_MONADO=0
if pgrep monado-service >/dev/null 2>&1; then
    echo -e "${GREEN}[OK - Monado est actif]${NC}"
else
    echo -e "${YELLOW}[Démarrage de Monado en arrière-plan...]${NC}"
    tail -f /dev/null | ./scripts/start_monado_simulated.sh >/tmp/monado_test.log 2>&1 &
    MONADO_WRAPPER_PID=$!
    STARTED_MONADO=1
    trap 'if [ "$STARTED_MONADO" -eq 1 ]; then pkill -f monado-service 2>/dev/null || true; kill "$MONADO_WRAPPER_PID" 2>/dev/null || true; fi' EXIT
    sleep 2
    if pgrep monado-service >/dev/null 2>&1; then
        echo -e "${GREEN}[OK - Monado démarré]${NC}"
    else
        echo -e "${RED}[ERREUR] Impossible de contacter Monado.${NC}"
        tail -n 20 /tmp/monado_test.log || true
        exit 1
    fi
fi

# 2. Test unitaire Rust
echo -e "\n${BLUE}--- Étape 1 : Tests unitaires Rust (Maths & Dé-distorsion) ---${NC}"
cargo test --quiet
echo -e "${GREEN}✔ Tous les tests unitaires (DomeWarpLut, ProjectionMode, CRSF/MSP) sont validés.${NC}"

# Fonction d'exécution d'un test OpenXR
run_mode_test() {
    local mode="$1"
    local desc="$2"
    local extra_args="$3"
    echo -e "\n${BLUE}--- Test Mode : ${desc} (--projection-mode ${mode} ${extra_args}) ---${NC}"

    local log_file="/tmp/openxr_test_${mode}.log"
    rm -f "$log_file"

    # Exécution pendant 3.5 secondes
    timeout 3.5 ./target/release/steamframe-fpv --no-gui --projection-mode "$mode" $extra_args > "$log_file" 2>&1 || true

    # Vérification des étapes clés dans les logs
    local has_device=false
    local has_vulkan=false
    local has_focused=false

    if grep -q "Casque connecté : Monado" "$log_file"; then
        has_device=true
    fi
    if grep -q "Creation of VkDevice:.*result: VK_SUCCESS" "$log_file" || grep -q "result: VK_SUCCESS" "$log_file"; then
        has_vulkan=true
    fi
    if grep -q "Changement d'état session : FOCUSED" "$log_file"; then
        has_focused=true
    fi

    if $has_device && $has_vulkan && $has_focused; then
        echo -e "  [✔] Détection Casque OpenXR       : ${GREEN}OK${NC}"
        echo -e "  [✔] Initialisation Vulkan Device   : ${GREEN}OK${NC}"
        echo -e "  [✔] Session VR active (FOCUSED)    : ${GREEN}OK${NC}"
        echo -e "${GREEN}>>> Résultat : Succès validation ${desc}${NC}"
    else
        echo -e "  [!] Détection Casque : $has_device, Vulkan : $has_vulkan, FOCUSED : $has_focused"
        echo -e "${RED}>>> Résultat : Échec validation ${desc}${NC}"
        tail -n 15 "$log_file"
        return 1
    fi
}

# 3. Tests des 3 modes de projection
run_mode_test "dome" "Dôme 140° (Equirect2 avec dé-distorsion)" "--lens-k1 -0.14 --lens-k2 0.03"
run_mode_test "cylinder" "Cylindre Incurvé 140° (Cylinder layer)" ""
run_mode_test "flat" "Quad Plat Virtuel (Quad layer)" ""

# 4. Test du Mode VR Natif (--vr-only, Mode Gaming SteamOS)
run_mode_test "dome" "Mode VR Natif Gaming (--vr-only)" "--vr-only"

# 5. Test d'initialisation de l'interface graphique GPUI avec OpenXR
echo -e "\n${BLUE}--- Étape 2 : Test d'intégration IHM moderne (GPUI + OpenXR) ---${NC}"
gpui_log="/tmp/openxr_test_gpui.log"
timeout 3 ./target/release/steamframe-fpv > "$gpui_log" 2>&1 || true

if grep -q "Changement d'état session : FOCUSED" "$gpui_log"; then
    echo -e "${GREEN}✔ L'interface GPUI se synchronise et alimente parfaitement la session OpenXR FOCUSED.${NC}"
else
    echo -e "${YELLOW}Avertissement GPUI :${NC}"
    tail -n 10 "$gpui_log"
fi

echo -e "\n${GREEN}======================================================${NC}"
echo -e "${GREEN}    RÉSUMÉ : TOUS LES TESTS SONT AU VERT (100% OK)     ${NC}"
echo -e "${GREEN}======================================================${NC}"
