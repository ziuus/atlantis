-- Real refraction behind Atlantis panels, using https://github.com/hyprnux/hyprglass
--   hyprpm add https://github.com/hyprnux/hyprglass && hyprpm enable hyprglass
-- Then require this file from hyprland.lua and set in ~/.config/atlantis/config.json:
--   "backdrop": "compositor", "theme_mode": 1
if hl.plugin.hyprglass then
    local hg = hl.plugin.hyprglass

    hg.config({
        default_theme = "dark",
        layers = { enabled = true, mask_mode = "contour", mask_threshold = 0.08 },
    })

    hg.preset("atlantis", {
        inherits = "clear",
        blur_strength = 1.0,
        edge_thickness_px = 20,
        edge_height = 28,
        chromatic_aberration = 0.4,
    })

    -- Only listed namespaces get glass, so the clock and ripple layers are left alone.
    for _, name in ipairs({
        "glass_island",
        "liquid-glass-control-hub",
        "liquid-glass-todo",
        "liquid-glass-dock",
        "atlantis-launcher",
    }) do
        hg.layer(name, { preset = "atlantis" })
    end
end
