#!/usr/bin/env bash
# Démarre Monado en mode casque VR simulé pour tester SteamFrame FPV sur PC
set -e

echo "=== Lancement de Monado en mode Simulateur HMD (Dummy Driver) ==="
echo "Astuce : La fenêtre de debug GUI vous permet d'observer la vue VR et de simuler les rotations de la tête à la souris."
echo "Appuyez sur Ctrl+C pour arrêter le service."
echo ""

# S'assurer que le runtime Monado est sélectionné
if [ -f "/usr/share/openxr/1/openxr_monado.json" ]; then
    export XR_RUNTIME_JSON="/usr/share/openxr/1/openxr_monado.json"
fi

# Variables Monado pour activer le pilote simulé et l'affichage fenêtré de debug
export U_DRIVER=dummy
export XRT_COMPOSITOR_COMPUTE=0
export XRT_DEBUG_GUI=1
export XRT_CURATED_GUI=1
export IPC_USE_DEBUG_GUI=1
export IPC_EXIT_ON_DISCONNECT=0

exec monado-service
