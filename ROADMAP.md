# Atlantis Roadmap

## v0.1.x (Current)
- 6-widget Liquid Glass shell: Dynamic Island, 8-box Customizable Top-Left Control Hub, Todo/Calendar, Dock, 2-Card Launcher, Center Clock
- Universal Linux Wayland Compositor Adapter (Hyprland, Sway, Niri, Generic wlroots)
- `App BG: Solid` adaptive backdrop above apps + `Eco` Power Save mode (`0.0%` idle CPU)
- Customizable `font_scale` + `clock.boxes` layout
- Native SVG icon rasterization (`resvg`) in Launcher & Dock
- Wallpaper-adaptive `Auto` color theme with chromatic shadows and sloped icon/label ink
- Zero-dependency native Rust `org.freedesktop.Notifications` D-Bus daemon
- Zero-dependency native Rust `org.kde.StatusNotifierWatcher` D-Bus tray daemon (zero Python child processes)
- Smooth `HoverRamp` easing inside Dynamic Island tabs and controls (`MusicExpanded` transport halos & `Notifications` pills/rows)
- Custom Widget Plugin API (`~/.config/atlantis/widgets/*.json` + `atlantis widget list|test|new`)

## v0.2 (Next)
- Prebuilt Linux `x86_64` & Windows `.exe` GitHub Release binaries
- Dodo Payments / Gumroad commercial checkout integration
