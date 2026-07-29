import QtQuick 6.0

/// Compact root block used by the keyboard-driven elliptical carousel.
/// No pointer handlers are installed.
Item {
    id: root

    property var category: ({})
    property var entries: []
    property var theme: null
    property bool isHighlighted: false
    // The root block itself is "selected" only when its own path is
    // exactly the selection (not merely the container of a selected
    // descendant, which is the weaker `isHighlighted`). Passed in
    // directly from main.qml -- mirrors `isHighlighted`'s existing
    // external-binding pattern.
    property bool isRootSelected: false
    property string selectedEntryPath: ""
    property int maxVisibleEntries: 5
    property var displayedEntries: selectWindow(entries, selectedEntryPath, maxVisibleEntries)
    // Shared pulse clock (see window.pulsePhase in main.qml / Spoke.qml's
    // header comment) -- the same breathing language used by active
    // lanes, applied here to whichever block is currently selected. The
    // cosine already interpolates smoothly every frame, so the fill
    // opacities driven by it are NOT also wrapped in a `Behavior` --
    // stacking a discrete-jump smoother on top of an already-continuous
    // signal is redundant and, empirically, unreliable in this Qt build
    // when the animated target changes every frame.
    property real pulsePhase: 0
    readonly property real breathe: (1 - Math.cos(pulsePhase * 2 * Math.PI)) / 2

    implicitWidth: 184
    implicitHeight: contentColumn.height + 4

    function selectWindow(allEntries, selectedPath, limit) {
        if (limit <= 0) return [];
        if (!allEntries || allEntries.length <= limit) return allEntries || [];
        var selectedIndex = -1;
        for (var i = 0; i < allEntries.length; i++) {
            if (allEntries[i].path === selectedPath) {
                selectedIndex = i;
                break;
            }
        }
        if (selectedIndex < 0) return allEntries.slice(0, limit);
        var start = Math.max(0, selectedIndex - Math.floor(limit / 2));
        start = Math.min(start, allEntries.length - limit);
        return allEntries.slice(start, start + limit);
    }

    Column {
        id: contentColumn
        width: parent.width
        spacing: 2

        Item {
            id: headerBox
            width: parent.width
            height: headerText.implicitHeight + 4

            Rectangle {
                anchors.fill: parent
                radius: 2
                color: theme ? theme.accentOrange : "#FF7D27"
                opacity: root.isRootSelected
                    ? ((theme ? theme.selectedFillMin : 0.10) + ((theme ? theme.selectedFillMax : 0.20) - (theme ? theme.selectedFillMin : 0.10)) * (1 - root.breathe))
                    : 0
                border.width: root.isRootSelected ? 1 : 0
                border.color: theme ? theme.accentOrange : "#FF7D27"
            }

            Text {
                id: headerText
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.margins: 2
                text: {
                    var prefix = root.category.expanded ? "▾" : "▸";
                    var count = root.category.childCount || 0;
                    return prefix + " " + (root.category.name || "?") + "/  " + count;
                }
                font.family: theme ? theme.fontMono : "monospace"
                font.pixelSize: 11
                font.weight: (root.isHighlighted || root.isRootSelected) ? Font.DemiBold : Font.Normal
                // A sibling of the pulsing background Rectangle (not its
                // child), so this text's own opacity is never multiplied
                // by the fill's animated opacity -- it stays fully
                // readable at every point in the glow cycle.
                color: theme ? theme.accentOrange : "#FF7D27"
                opacity: root.isRootSelected ? 1.0 : (root.isHighlighted ? 1.0 : 0.58)
                elide: Text.ElideRight
            }
        }

        Repeater {
            model: root.displayedEntries
            delegate: Item {
                required property var modelData
                width: contentColumn.width
                height: 17
                property int indent: Math.min(28, Math.max(0, modelData.depth - root.category.depth - 1) * 8)
                property bool selected: modelData.path === root.selectedEntryPath

                property real entryFillOpacity: parent.selected
                    ? ((root.theme ? root.theme.selectedFillMin : 0.10)
                       + ((root.theme ? root.theme.selectedFillMax : 0.20) - (root.theme ? root.theme.selectedFillMin : 0.10)) * (1 - root.breathe))
                    : 0
                Rectangle {
                    anchors.fill: parent
                    radius: 1
                    color: theme ? theme.accentOrange : "#FF7D27"
                    opacity: parent.entryFillOpacity
                    border.width: parent.selected ? 1 : 0
                    border.color: theme ? theme.accentOrange : "#FF7D27"
                }

                Text {
                    x: parent.indent
                    width: 42
                    anchors.verticalCenter: parent.verticalCenter
                    text: modelData.contentBytes || ""
                    horizontalAlignment: Text.AlignRight
                    color: theme ? theme.accentOrange : "#FF7D27"
                    opacity: parent.selected ? 0.78 : 0.28
                    font.family: theme ? theme.fontMono : "monospace"
                    font.pixelSize: 9
                    elide: Text.ElideRight
                }

                Rectangle {
                    x: parent.indent + 48
                    width: 2
                    height: 2
                    radius: 1
                    anchors.verticalCenter: parent.verticalCenter
                    color: theme ? theme.accentOrange : "#FF7D27"
                    opacity: modelData.activity === "none" ? 0 : (modelData.activity === "strong" ? 1 : 0.45)
                }

                Text {
                    x: parent.indent + 55
                    width: parent.width - x
                    anchors.verticalCenter: parent.verticalCenter
                    text: (modelData.kind === "DIR" ? "▸ " : "") + (modelData.name || "?")
                    color: theme ? theme.accentOrange : "#FF7D27"
                    opacity: parent.selected ? 1.0 : 0.46
                    font.family: theme ? theme.fontMono : "monospace"
                    font.pixelSize: 9
                    elide: Text.ElideRight
                }
            }
        }

        Text {
            visible: root.maxVisibleEntries > 0 && root.entries && root.entries.length > root.maxVisibleEntries
            width: parent.width
            text: "  ··· " + (root.entries.length - root.displayedEntries.length) + " more"
            color: theme ? theme.accentOrange : "#FF7D27"
            opacity: 0.24
            font.family: theme ? theme.fontMono : "monospace"
            font.pixelSize: 8
        }
    }
}
