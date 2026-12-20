## Résumé / Summary
- 

## Tests effectués / Verification
- [ ] `cargo test --workspace`
- [ ] `cargo check --workspace --locked`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] Testé en réel / avec la Mire de test (`🧪 Mire`)

## Sécurité / Safety check (si contrôleur / RP2350 / armement modifié)
- [ ] Armement impossible menu VR ouvert ou hors point mort (`N`)
- [ ] Gaz coupés à `0` lorsque le Menu VR est ouvert
- [ ] Désarmement toujours autorisé
