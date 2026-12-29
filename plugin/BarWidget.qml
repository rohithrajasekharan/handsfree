import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

BarWidget {
  id: root
  moduleName: "rohith.handsfree"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  // `handsfree setup` fills in where it is. Installed as a plugin from its
  // repository, the widget looks where cargo puts programs.
  readonly property string program: ""
  readonly property string find: 'PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"; command -v ' + (program || "handsfree") + ' >/dev/null'
  readonly property string help: "https://github.com/rohithrajasekharan/handsfree#install-it-as-a-plugin"

  // off, idle, open, listening, working or waiting: handsfree writes it to a file.
  property string mode: "off"
  property bool installed: true
  readonly property string shown: installed || mode !== "off" ? mode : "missing"
  readonly property bool busy: mode === "listening" || mode === "working"

  // handsfree writes one short line. Whatever is in the file, no more than this
  // is read, and anything longer, broken or half written leaves the icon as it was.
  readonly property int most: 256
  readonly property string file: Quickshell.env("XDG_RUNTIME_DIR") + "/handsfree-" + Quickshell.env("WAYLAND_DISPLAY") + ".json"
  property bool again: false

  function read() {
    if (reader.running) root.again = true
    else reader.running = true
  }

  function take(text) {
    if (text.length > root.most) return
    try {
      var next = JSON.parse(text).state
      if (["off", "idle", "open", "listening", "working", "waiting"].indexOf(next) !== -1) root.mode = next
    } catch (e) {
      // The rest is on its way, and changes the file again.
    }
  }

  // Without the program, any click shows how to get it.
  function ask(what) {
    if (!root.bar) return
    root.bar.run(root.find + " && exec " + (root.program || "handsfree") + " " + what + " || xdg-open " + root.help)
    look.running = true
  }

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  // Only watches; reading through it would take in the whole file.
  FileView {
    path: root.file
    watchChanges: true
    preload: false
    printErrors: false
    onFileChanged: {
      reload()
      root.read()
    }
  }

  Process {
    id: reader
    running: true
    command: ["sh", "-c", '[ -f "$1" ] && exec head -c "$2" -- "$1"', "sh", root.file, String(root.most + 1)]
    stdout: StdioCollector { onStreamFinished: root.take(text) }
    onExited: {
      if (!root.again) return
      root.again = false
      running = true
    }
  }

  // Once at the start, and again when clicked.
  Process {
    id: look
    running: true
    command: ["sh", "-c", root.find]
    onExited: function(code) { root.installed = code === 0 }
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
    tooltipText: strings.t("tooltip." + root.shown)
    onPressed: function(mouseButton) {
      root.ask(mouseButton === Qt.RightButton ? "toggle" : mouseButton === Qt.MiddleButton ? "stop" : "app")
    }
  }
}
