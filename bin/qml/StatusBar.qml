import QtQuick 6.0
import QtQuick.Controls 6.0
import QtQuick.Layouts 6.0

/// Bottom status bar showing mode indicator, keyboard hints, and current path.
Rectangle {
    id: root

    property var theme: null
    /// "NORMAL" or "FILTER"
    property string mode: "NORMAL"
    /// Current selected path displayed on the right
    property string currentPath: ""
    /// Whether the filter input is active
    property bool filterActive: false
    /// Filter query text
    property string filterText: ""

    height: 28
    color: theme ? theme.bgSurface : "#000000"
    border.width: 0

    // Top border line
    Rectangle {
        anchors.top: parent.top
        anchors.left: parent.left
        anchors.right: parent.right
        height: 1
        color: theme ? theme.accentOrange : "#FF7D27"
        opacity: 0.5
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 12
        anchors.rightMargin: 12
        spacing: 8

        // ── Mode indicator ───────────────────────────────────────────────
        Rectangle {

            id: modeBadge
            Layout.alignment: Qt.AlignVCenter
            implicitWidth: modeText.implicitWidth + 12
            implicitHeight: 18
            radius: 3
            color: theme ? theme.accentOrange : "#FF7D27"
            opacity: 0.2

            Text {
                id: modeText
                anchors.centerIn: parent
                text: root.filterActive ? "FILTER" : root.mode
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 10
                font.weight: Font.Bold
                color: theme ? theme.accentOrange : "#FF7D27"
            }

            Behavior on color { ColorAnimation { duration: 150 } }
        }

        // ── Filter text (visible when filtering) ─────────────────────────
        Text {
            Layout.alignment: Qt.AlignVCenter
            visible: root.filterActive
            text: "/" + root.filterText
            font.family: theme ? theme.fontMono : "monospace"
            font.pixelSize: 10
            color: theme ? theme.accentOrange : "#FF7D27"
        }

        // ── Keyboard hints ───────────────────────────────────────────────
        Text {
            Layout.alignment: Qt.AlignVCenter
            text: "l/h orbit roots   j/k select   ↵/d open·expand   / filter   r refresh   q quit"
            font.family: theme ? theme.fontMono : "monospace"
            font.pixelSize: 9
            color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.5
        }

        // ── Spacer ───────────────────────────────────────────────────────
        Item { Layout.fillWidth: true }

        // ── Current path ─────────────────────────────────────────────────
        Text {
            Layout.alignment: Qt.AlignVCenter
            text: root.currentPath
            font.family: theme ? theme.fontMono : "monospace"
            font.pixelSize: 9
            color: theme ? theme.accentOrange : "#FF7D27"
            elide: Text.ElideLeft
        }
    }
}
