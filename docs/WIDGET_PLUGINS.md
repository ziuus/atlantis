# Custom Widget Plugin API

Drop declarative JSON widget manifests into `~/.config/atlantis/widgets/` (or `~/.local/share/atlantis/widgets/`) to add up to 3 live telemetry or quick-action pills to the **Hub Overview** drawer (`src/clock.rs`).

## Manifest Schema

```json
{
  "id": "gpu-temp",
  "title": "GPU",
  "command": "cat /sys/class/drm/card0/device/hwmon/hwmon*/temp1_input | awk '{printf \"%.0f°C\", $1/1000}'",
  "interval_secs": 5,
  "on_click": "foot -e btop",
  "max_chars": 16
}
```

- `id`: `[a-z0-9_-]+` (max 40 chars)
- `title`: display label
- `command`: optional shell command polled asynchronously when the Hub is open (`interval_secs` clamped `2..=3600`)
- `static_value`: optional static text when no command is needed
- `on_click`: optional command spawned detached when the pill is clicked
- `max_chars`: output truncation limit (`4..=32`)

## CLI Commands

```bash
atlantis widget new gpu-temp
atlantis widget test gpu-temp
atlantis widget list
```
