#!/usr/bin/env python3
"""Minimal org.kde.StatusNotifierWatcher D-Bus helper for Atlantis.

Tracks live StatusNotifierItem (SNI) tray applications (Discord, Steam, OBS,
ProtonVPN, Telegram, etc.), writes `~/.local/state/atlantis_tray.json`, and
supports activating any registered tray item from the command line:

    atlantis-tray.py daemon            # run watcher (safe no-op if one exists)
    atlantis-tray.py activate <svc> [path] [x] [y]
    atlantis-tray.py menu <svc> [path] [x] [y]
"""

import json
import os
import sys
import tempfile
from pathlib import Path

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

WATCHER_BUS = "org.kde.StatusNotifierWatcher"
WATCHER_PATH = "/StatusNotifierWatcher"
WATCHER_IFACE = "org.kde.StatusNotifierWatcher"
ITEM_IFACE = "org.kde.StatusNotifierItem"
PROPS_IFACE = "org.freedesktop.DBus.Properties"

STATE_PATH = Path.home() / ".local" / "state" / "atlantis_tray.json"


def parse_item_ref(raw: str, sender: str):
    if raw.startswith("/"):
        return sender, raw
    if "/" in raw and not raw.startswith(":"):
        idx = raw.find("/")
        return raw[:idx], raw[idx:]
    return raw, "/StatusNotifierItem"


def query_item_meta(bus, service: str, obj_path: str):
    meta = {
        "id": service,
        "title": service.split(".")[-1],
        "service": service,
        "path": obj_path,
        "icon_name": "",
        "status": "Active",
    }
    try:
        proxy = bus.get_object(service, obj_path)
        props = dbus.Interface(proxy, PROPS_IFACE)
        for key, field in [
            ("Id", "id"),
            ("Title", "title"),
            ("IconName", "icon_name"),
            ("Status", "status"),
        ]:
            try:
                val = str(props.Get(ITEM_IFACE, key))
                if val:
                    meta[field] = val
            except Exception:
                pass
    except Exception:
        return None
    return meta


def write_state(items):
    STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=STATE_PATH.parent, prefix=".tray_", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(items, f)
        os.replace(tmp, STATE_PATH)
    except Exception:
        try:
            os.unlink(tmp)
        except OSError:
            pass


class StatusNotifierWatcher(dbus.service.Object):
    def __init__(self, bus):
        self.bus = bus
        self.items = {}  # (service, path) -> meta
        bus_name = dbus.service.BusName(WATCHER_BUS, bus=bus)
        super().__init__(bus_name, WATCHER_PATH)
        self.bus.add_signal_receiver(
            self._on_name_owner_changed,
            signal_name="NameOwnerChanged",
            dbus_interface="org.freedesktop.DBus",
            bus_name="org.freedesktop.DBus",
        )
        write_state([])

    def _flush(self):
        write_state(sorted(self.items.values(), key=lambda x: x["title"].lower()))

    def _on_name_owner_changed(self, name, old_owner, new_owner):
        if old_owner and not new_owner:
            removed = [k for k in self.items if k[0] == name or k[0] == old_owner]
            if removed:
                for k in removed:
                    self.items.pop(k, None)
                    self.StatusNotifierItemUnregistered(f"{k[0]}{k[1]}")
                self._flush()

    @dbus.service.method(WATCHER_IFACE, in_signature="s", out_signature="", sender_keyword="sender")
    def RegisterStatusNotifierItem(self, service, sender=None):
        svc, obj_path = parse_item_ref(str(service), str(sender or ""))
        fallback_name = obj_path.rsplit("/", 1)[-1] or svc.split(".")[-1] or "Tray App"
        meta = query_item_meta(self.bus, svc, obj_path) or {
            "id": svc or fallback_name,
            "title": fallback_name,
            "service": svc,
            "path": obj_path,
            "icon_name": "",
            "status": "Active",
        }
        if not meta.get("title"):
            meta["title"] = meta.get("id") or fallback_name
        if not meta.get("service"):
            meta["service"] = svc
        self.items[(svc, obj_path)] = meta
        self._flush()
        self.StatusNotifierItemRegistered(f"{svc}{obj_path}")

    @dbus.service.method(WATCHER_IFACE, in_signature="s", out_signature="")
    def RegisterStatusNotifierHost(self, _service):
        self.StatusNotifierHostRegistered()

    @dbus.service.signal(WATCHER_IFACE, signature="s")
    def StatusNotifierItemRegistered(self, service):
        pass

    @dbus.service.signal(WATCHER_IFACE, signature="s")
    def StatusNotifierItemUnregistered(self, service):
        pass

    @dbus.service.signal(WATCHER_IFACE, signature="")
    def StatusNotifierHostRegistered(self):
        pass

    @dbus.service.method(PROPS_IFACE, in_signature="ss", out_signature="v")
    def Get(self, iface, prop):
        if iface == WATCHER_IFACE:
            if prop == "RegisteredStatusNotifierItems":
                return dbus.Array([f"{s}{p}" for (s, p) in self.items], signature="s")
            if prop == "IsStatusNotifierHostRegistered":
                return dbus.Boolean(True)
            if prop == "ProtocolVersion":
                return dbus.Int32(0)
        raise dbus.exceptions.DBusException(f"Unknown property {iface}.{prop}")

    @dbus.service.method(PROPS_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, iface):
        if iface == WATCHER_IFACE:
            return {
                "RegisteredStatusNotifierItems": dbus.Array(
                    [f"{s}{p}" for (s, p) in self.items], signature="s"
                ),
                "IsStatusNotifierHostRegistered": dbus.Boolean(True),
                "ProtocolVersion": dbus.Int32(0),
            }
        return {}


def invoke_item(method: str, service: str, obj_path: str, x: int, y: int):
    bus = dbus.SessionBus()
    proxy = bus.get_object(service, obj_path)
    iface = dbus.Interface(proxy, ITEM_IFACE)
    getattr(iface, method)(int(x), int(y))


def main():
    cmd = sys.argv[1] if len(sys.argv) > 1 else "daemon"
    if cmd in ("activate", "menu"):
        if len(sys.argv) < 3:
            return 1
        service = sys.argv[2]
        obj_path = sys.argv[3] if len(sys.argv) > 3 else "/StatusNotifierItem"
        x = int(sys.argv[4]) if len(sys.argv) > 4 else 0
        y = int(sys.argv[5]) if len(sys.argv) > 5 else 0
        invoke_item("Activate" if cmd == "activate" else "ContextMenu", service, obj_path, x, y)
        return 0

    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    if bus.name_has_owner(WATCHER_BUS):
        # Another watcher (e.g. waybar/panel) already owns the bus; do not fight it.
        return 0
    _watcher = StatusNotifierWatcher(bus)
    GLib.MainLoop().run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
