#!/usr/bin/env python3
"""A minimal freedesktop notification daemon for bide's desktop tests.

It stands in for the desktop's notification server (dunst, mako, GNOME Shell)
at bide's outbound boundary, so the real `notify-send` in bide's default
command can deliver over D-Bus. Each Notify call is appended to a JSON-lines
log. Usage: notification_server.py LOG_PATH
"""

import json
import sys

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

BUS_NAME = "org.freedesktop.Notifications"
OBJECT_PATH = "/org/freedesktop/Notifications"


class Notifications(dbus.service.Object):
    def __init__(self, bus, log_path):
        super().__init__(dbus.service.BusName(BUS_NAME, bus), OBJECT_PATH)
        self.log_path = log_path
        self.next_id = 1

    @dbus.service.method(BUS_NAME, in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app_name, replaces_id, app_icon, summary, body, actions, hints, timeout):
        record = {
            "app_name": str(app_name),
            "summary": str(summary),
            "body": str(body),
            "urgency": int(hints["urgency"]) if "urgency" in hints else None,
            "expire_timeout": int(timeout),
        }
        with open(self.log_path, "a", encoding="utf-8") as log:
            log.write(json.dumps(record) + "\n")
        notification_id = self.next_id
        self.next_id += 1
        return dbus.UInt32(notification_id)

    @dbus.service.method(BUS_NAME, out_signature="as")
    def GetCapabilities(self):
        return ["body"]

    @dbus.service.method(BUS_NAME, out_signature="ssss")
    def GetServerInformation(self):
        return ("bide-test", "bide", "1", "1.2")

    @dbus.service.method(BUS_NAME, in_signature="u")
    def CloseNotification(self, notification_id):
        pass


def main():
    DBusGMainLoop(set_as_default=True)
    Notifications(dbus.SessionBus(), sys.argv[1])
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
