# Atlantis Commercial Launch Plan — Free Lite + Paid Pro + Packs

**Model:** **Atlantis Lite (Free)** drives installs & trust -> **Atlantis Liquid Glass Pro ($12 early bird / $19 one-time)** captures buyers -> **Living Desktop Packs ($5 single / $12 3-pack)** drive expansion & creator ecosystem.

## 1. Product Tier Matrix
| Feature | **Atlantis Lite (Free)** | **Atlantis Pro ($12 / $19)** |
|---|---|---|
| Panels & Theme | Opaque solid panels (`style_mode: 0.0`), wallpaper Material accent | Full physical WGPU/WGSL optical refraction, dispersion & Fresnel bevels |
| Top Pill / Island | Compact pill + time + notifications + basic media/quick settings | Full 5-page Island + `Water FX` hover/ripple physics |
| Center Hero Clock | Off by default (`minimal-lite` preset) | Clear crystal refractive clock + adaptive dark/light meniscus |
| Side Panels & Lock | Basic auto-hide dock & launcher | `Hub`, `Tasks/Agenda`, animated Lock Screen with live fingerprint spring |
| Living Desktop Packs | `minimal-lite` only | Unlimited packs + 1-click installer + signed updates |

> Design restraint for **Lite** is inspired by `mj42584/shell-fedora-hyprland` (tiny opaque pill that stays out of the way) — implemented 100% natively in our own Rust engine.

## 2. Pack Catalog (`packs/`)
| Pack ID | Name | Tier | Tuning Direction |
|---|---|---|---|
| `minimal-lite` | Minimal Lite | `free` | Quiet opaque wallpaper-toned shell, zero refraction overhead |
| `obsidian-ember` | Obsidian Ember | `paid` | Dark high-contrast amber/crimson crystal glass |
| `fuji-dawn` | Fuji Dawn | `paid` | Rose-indigo dusk crystal refraction |
| `daybreak-glass` | Daybreak Glass | `paid` | Airy bright daylight sky adaptive glass |

> **Before selling:** Only bundle `wallpaper.jpg` files you own, commissioned, generated, or have explicit commercial redistribution rights for. Git tracks `pack.json` recipes only.

## 3. Pack CLI (implemented in `src/packs.rs`)
- `atlantis pack list` — lists user + built-in packs
- `atlantis pack apply <id-or-path>` — safely patches allowlisted `config.json` keys, applies bundled `wallpaper.jpg` via `awww`/`swww` if present, and reloads live
- `atlantis pack export <id> <name>` — snapshots current optical glass setup to `~/.local/share/atlantis/packs/<id>/pack.json`

## 4. Checkout, Licensing & Delivery
- Storefront: **Polar.sh** or **Lemon Squeezy** (handles VAT/GST, zip delivery, license keys)
- Licensing split: Keep existing MIT commits open; ship **Pro** packaging (signed `.exe` / Linux packages, auto-updater, paid pack store, license activation) in a private wrapper/repo
- Deliverables per pack zip: `pack.json`, `wallpaper.jpg` (4K original/licensed), `preview.jpg`, `README.txt` (`atlantis pack apply .`)

## 5. Launch Demo Clips (15s vertical + 16:9)
1. **Lite -> Pro -> Packs flip:** 1-command switch `minimal-lite` -> `obsidian-ember` -> `fuji-dawn` -> `daybreak-glass` showing instant glass/shadow/ink adaptation.
2. **Smoothness clip:** Expanding Island, Control Center, and Launcher at 60fps on integrated GPU (Intel UHD 620).
3. **Channels:** `r/hyprland`, `r/unixporn`, `r/windows11`, X, YouTube Shorts.

## 6. Next Engineering Milestones
1. Add pack browser tab inside **Manage Atlantis** (1-click apply + preview thumbnails).
2. Add Windows `pack apply` parity in `atlantis-win`.
3. Add `pro` feature-gate build profile & NSIS/AppImage release automation.
4. Replace remaining `6.6 MB` `atlantis-tray.py` with native Rust SNI watcher.
