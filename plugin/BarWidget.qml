import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

// Written by handsfree; `handsfree setup` replaces it.
BarWidget {
  id: root
  moduleName: "@ID@"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  readonly property string program: "@PROGRAM@"
  // off, idle, open, listening, working or waiting: handsfree writes it to a file.
  property string mode: "off"
  readonly property bool busy: mode === "listening" || mode === "working"

  function take(text) {
    try {
      var next = JSON.parse(text).state
      if (["off", "idle", "open", "listening", "working", "waiting"].indexOf(next) !== -1) root.mode = next
    } catch (e) {
      // Caught halfway through being written; the rest is on its way.
    }
  }

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  FileView {
    path: Quickshell.env("XDG_RUNTIME_DIR") + "/handsfree-" + Quickshell.env("WAYLAND_DISPLAY") + ".json"
    watchChanges: true
    printErrors: false
    onLoaded: root.take(text())
    onFileChanged: reload()
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    // Themes choose the colors, and some use one for everything, so the states
    // that want something from you differ in shape too.
    text: root.mode === "listening" ? "󰍬" : root.mode === "waiting" ? "󰘥" : "󰷀"
    foreground: root.busy ? Commons.Color.accent : (root.bar ? root.bar.barForeground : Commons.Color.foreground)
    active: root.mode === "waiting"
    dimmed: root.mode === "off"
    tooltipText: strings.t("tooltip." + root.mode)
    onPressed: function(mouseButton) {
      if (!root.bar) return
      if (mouseButton === Qt.RightButton) root.bar.run(root.program + " toggle")
      else if (mouseButton === Qt.MiddleButton) root.bar.run(root.program + " stop")
      else root.bar.run(root.program + " app")
    }
  }
}
