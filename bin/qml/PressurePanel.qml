import QtQuick 6.0
import QtQuick.Controls 6.0

/// Lower-right pressure panel showing memory utilization bars.
Rectangle {
    id: root

    property var theme: null
    /// Working percentage (0–100)
    property real workingPct: 57
    /// Episodic percentage (0–100)
    property real episodicPct: 34
    /// Cold percentage (0–100)
    property real coldPct: 9
    /// Active count display
    property int activeCount: 0
    /// Total entries display
    property int totalEntries: 0
    /// GC status text
    property string gcStatus: "idle"

    width: 220
    height: childrenRect.height + 20
    color: theme ? theme.bgDeep : "#000000"
    border.color: theme ? theme.accentOrange : "#FF7D27"
    border.width: 1
    radius: 4

    Column {
        x: 10
        y: 8
        spacing: 4

        // ── Header ───────────────────────────────────────────────────────
        Text {
            text: "PRESSURE"
            font.family: theme ? theme.fontDisplay : "monospace"
            font.pixelSize: 10
            font.letterSpacing: 2
            color: theme ? theme.accentOrange : "#FF7D27"
        }

        Rectangle {
            width: parent.width
            height: 1
            color: theme ? theme.accentOrange : "#FF7D27"
            opacity: 0.3
        }

        // ── Utilization bars ─────────────────────────────────────────────
        // Working
        Row {
            spacing: 4
            Text {
                text: "working"
                width: 55
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 9
                color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.5
            }
            Rectangle {
                width: 100
                height: 8
                radius: 2
                color: theme ? theme.bgSurface : "#000000"
                clip: true
                Rectangle {
                    width: parent.width * root.workingPct / 100
                    height: parent.height
                    radius: 2
                    color: theme ? theme.accentOrange : "#FF7D27"
                    Behavior on width { NumberAnimation { duration: 300 } }
                }
            }
            Text {
                text: Math.round(root.workingPct) + "%"
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 9
                color: theme ? theme.accentOrange : "#FF7D27"
            }
        }

        // Episodic
        Row {
            spacing: 4
            Text {
                text: "episodic"
                width: 55
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 9
                color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.5
            }
            Rectangle {
                width: 100
                height: 8
                radius: 2
                color: theme ? theme.bgSurface : "#000000"
                clip: true
                Rectangle {
                    width: parent.width * root.episodicPct / 100
                    height: parent.height
                    radius: 2
                    color: theme ? theme.accentOrange : "#FF7D27"
                    Behavior on width { NumberAnimation { duration: 300 } }
                }
            }
            Text {
                text: Math.round(root.episodicPct) + "%"
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 9
                color: theme ? theme.accentOrange : "#FF7D27"
            }
        }

        // Cold
        Row {
            spacing: 4
            Text {
                text: "cold"
                width: 55
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 9
                color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.5
            }
            Rectangle {
                width: 100
                height: 8
                radius: 2
                color: theme ? theme.bgSurface : "#000000"
                clip: true
                Rectangle {
                    width: parent.width * root.coldPct / 100
                    height: parent.height
                    radius: 2
                    color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.3
                    Behavior on width { NumberAnimation { duration: 300 } }
                }
            }
            Text {
                text: Math.round(root.coldPct) + "%"
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 9
                color: theme ? theme.accentOrange : "#FF7D27"
            }
        }

        // ── GC status ────────────────────────────────────────────────────
        Text {
            text: "gc " + root.gcStatus
            font.family: theme ? theme.fontMono : "monospace"
            font.pixelSize: 9
            color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.5
        }
    }
}
