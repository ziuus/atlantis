# Atlantis Living Desktop Packs — Launch Plan (Path A)

**Model:** Free Atlantis shell + **paid 1-click Living Desktop packs** ($5 single / $12 3-pack founder bundle).

## 1. The 3 Launch Packs (`packs/`)
| Pack ID | Name | Tuning Direction |
|---|---|---|
| `obsidian-ember` | Obsidian Ember | Dark high-contrast amber/crimson crystal glass |
| `fuji-dawn` | Fuji Dawn | Rose-indigo dusk crystal refraction |
| `daybreak-glass` | Daybreak Glass | Airy bright daylight sky adaptive glass |

> **Important before selling:** Only bundle `wallpaper.jpg` files you own, commissioned, generated, or have explicit commercial redistribution rights for. The git repo intentionally ships `pack.json` recipes only.

## 2. Pack Format (implemented in `src/packs.rs`)
- `atlantis pack list` — lists user + built-in packs
- `atlantis pack apply <id-or-path>` — safely patches allowlisted `config.json` keys, applies bundled `wallpaper.jpg` via `awww`/`swww` if present, and reloads live
- `atlantis pack export <id> <name>` — snapshots current optical glass setup to `~/.local/share/atlantis/packs/<id>/pack.json`

## 3. Checkout & Delivery
- Storefront: **Polar.sh** or **Lemon Squeezy** (handles VAT/GST, zip delivery, license emails)
- Tiers: **$5** single pack · **$12** 3-pack founder bundle (first 100 buyers) · **$19** later
- Deliverables per zip: `pack.json`, `wallpaper.jpg` (4K original/licensed), `preview.jpg`, `README.txt` (`atlantis pack apply .`)

## 4. Launch Demo Clips (15s vertical + 16:9)
1. **Before/after clip:** Switching between `obsidian-ember`, `fuji-dawn`, and `daybreak-glass` in 1 command showing clock refraction + sloped shadows + icon ink adapting live.
2. **Smoothness clip:** Expanding Island, Control Center, and Launcher at 60fps on integrated GPU (Intel UHD 620).
3. **Post channels:** `r/hyprland`, `r/unixporn`, `r/windows11`, X, YouTube Shorts.

## 5. Next Engineering Milestones
1. Add pack browser tab inside **Manage Atlantis** (1-click apply with preview thumbnails).
2. Add Windows `pack apply` parity in `atlantis-win`.
3. Replace remaining `6.6 MB` `atlantis-tray.py` with native Rust SNI watcher.
