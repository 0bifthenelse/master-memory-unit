import QtQuick 6.0

/// Keyboard-driven metadata view for roots, folders, files, and empty paths.
Rectangle {
    id: root

    property var theme: null
    property string selectedPath: ""
    property var relativeTimeFn: null
    property bool visiblePanel: true
    property var entryDetail: ({})
    property var dataRows: [
        { label: "path", value: root.selectedPath || "not available" },
        { label: "type", value: root.entryDetail.kind || "unavailable" },
        { label: "entries", value: root.entryDetail.childCount !== undefined ? root.entryDetail.childCount + " nodes" : "not available" },
        { label: "resident", value: root.entryDetail.contentBytes || "not available" },
        { label: "tokens", value: root.entryDetail.tokenEstimate !== undefined ? root.entryDetail.tokenEstimate : "not available" },
        { label: "last read", value: root.readAge(root.entryDetail.lastReadAgeMs) },
        { label: "last write", value: root.relativeTimeFn ? root.relativeTimeFn(root.entryDetail.lastWrite) : (root.entryDetail.lastWrite || "not available") },
        { label: "integrity", value: root.entryDetail.hashPrefix ? "ok · sha " + root.entryDetail.hashPrefix : "indexed" },
        { label: "owner", value: root.entryDetail.owner || "master memory unit mcp" }
    ]

    function readAge(ageMs) {
        if (ageMs === undefined || ageMs < 0) return "not available";
        if (ageMs < 1000) return "now";
        return Math.floor(ageMs / 1000) + "s ago";
    }

    visible: visiblePanel
    width: 320
    height: 212
    color: theme ? theme.bgDeep : "#000000"
    border.color: theme ? theme.accentOrange : "#FF7D27"
    border.width: 1
    opacity: visiblePanel ? 0.92 : 0
    Behavior on opacity { NumberAnimation { duration: 150 } }

    Column {
        anchors.fill: parent
        anchors.margins: 10
        spacing: 3

        Text {
            text: "INSPECT"
            font.family: theme ? theme.fontMono : "monospace"
            font.pixelSize: 10
            font.letterSpacing: 2
            color: theme ? theme.accentOrange : "#FF7D27"
            opacity: 0.86
        }

        Rectangle {
            width: parent.width
            height: 1
            color: theme ? theme.accentOrange : "#FF7D27"
            opacity: 0.22
        }

        Repeater {
            model: root.dataRows
            delegate: Row {
                required property var modelData
                width: parent.width
                height: 16

                Text {
                    width: 72
                    text: modelData.label
                    font.family: theme ? theme.fontMono : "monospace"
                    font.pixelSize: 9
                    color: theme ? theme.accentOrange : "#FF7D27"
                    opacity: 0.34
                }
                Text {
                    width: 224
                    text: modelData.value
                    horizontalAlignment: Text.AlignRight
                    elide: Text.ElideLeft
                    font.family: theme ? theme.fontMono : "monospace"
                    font.pixelSize: 9
                    color: theme ? theme.accentOrange : "#FF7D27"
                    opacity: 0.72
                }
            }
        }
    }
}
