import QtQuick 6.0

/// Stable terminal-style origin for the radial memory topology.
Item {
    id: root

    width: 190
    height: 172
    property var theme: null
    property string statsText: ""
    property string rootLabel: "/master"
    property bool eyesOpen: false

    // Boundary geometry for lane-attachment math (main.qml's
    // rectBoundaryPoint()). Local coordinates relative to this Item's
    // top-left; main.qml adds root.x/root.y to translate into scene space.
    // Kept a few px beyond the visible chip border so lanes terminate just
    // outside the glow halo rather than touching the stroke exactly.
    readonly property point faceCenter: Qt.point(width / 2, chip.y + chip.height / 2)
    readonly property size faceHalfSize: Qt.size(chip.width / 2 + 6, chip.height / 2 + 6)
    // Instruction overlay state is independent from all face and lane animations.
    property string instructionPath: ""
    property string instructionKind: ""
    property real instructionOpacity: 0
    property int instructionGeneration: 0

    function triggerDeploy(path, kind) {
        instructionGeneration++;
        instructionPath = path;
        instructionKind = kind;
        instructionOpacity = 1.0;
        instructionHoldTimer.restart();
        instructionClearTimer.stop();
    }

    Timer {
        id: instructionHoldTimer
        interval: 1200
        repeat: false
        onTriggered: {
            instructionOpacity = 0;
            instructionClearTimer.restart();
        }
    }

    Timer {
        id: instructionClearTimer
        interval: 250
        repeat: false
        onTriggered: {
            if (instructionOpacity === 0) {
                instructionPath = "";
                instructionKind = "";
            }
        }
    }

    Text {
        id: deployLabel
        anchors.bottom: chip.top
        anchors.bottomMargin: 32
        anchors.horizontalCenter: parent.horizontalCenter
        visible: root.instructionPath.length > 0
        text: {
            var prefix = root.instructionKind === "read" ? "READ " : "WRITE ";
            var path = root.instructionPath;
            if (path.length > 42)
                path = "\u2026" + path.slice(-40);
            return prefix + path;
        }
        color: theme ? theme.accentOrange : "#FF7D27"
        opacity: root.instructionOpacity
        Behavior on opacity { NumberAnimation { duration: 200 } }
        font.family: theme ? theme.fontMono : "monospace"
        font.pixelSize: 8
        font.letterSpacing: 1
    }

    function pulseActivity() {
        activityFlash.restart();
    }

    // Reserved: the robot face design must remain visually untouched; the
    // vertical rhythm that used to hold the "ROOT" label is preserved as
    // blank space so removing the text does not shift the chip/eyes/label.
    Item {
        anchors.top: parent.top
        anchors.horizontalCenter: parent.horizontalCenter
        width: 1
        height: 19
    }

    Rectangle {
        anchors.top: parent.top
        anchors.topMargin: 19
        anchors.horizontalCenter: parent.horizontalCenter
        width: 1
        height: 9
        color: theme ? theme.accentOrange : "#FF7D27"
        opacity: 0.5
    }

    Rectangle {
        id: chip
        anchors.top: parent.top
        anchors.topMargin: 28
        anchors.horizontalCenter: parent.horizontalCenter
        width: 126
        height: 78
        radius: 2
        color: theme ? theme.bgDeep : "#000000"
        border.color: theme ? theme.accentOrange : "#FF7D27"
        border.width: 1

        Rectangle {
            id: halo
            anchors.fill: parent
            anchors.margins: -5
            z: -1
            color: "transparent"
            border.color: theme ? theme.accentOrange : "#FF7D27"
            border.width: 1
            opacity: 0
        }

        Rectangle { x: 7; y: 7; width: 3; height: 3; color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.32 }
        Rectangle { x: chip.width - 10; y: 7; width: 3; height: 3; color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.32 }
        Rectangle { x: 7; y: chip.height - 10; width: 3; height: 3; color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.32 }
        Rectangle { x: chip.width - 10; y: chip.height - 10; width: 3; height: 3; color: theme ? theme.accentOrange : "#FF7D27"; opacity: 0.32 }

        Row {
            id: eyes
            anchors.horizontalCenter: parent.horizontalCenter
            anchors.top: parent.top
            anchors.topMargin: 21
            spacing: 31

            Repeater {
                model: 2
                delegate: Rectangle {
                    width: 14
                    height: root.eyesOpen ? 14 : 2
                    radius: root.eyesOpen ? 7 : 1
                    color: theme ? theme.accentOrange : "#FF7D27"
                    opacity: root.eyesOpen ? 1.0 : 0.56
                    Behavior on height {
                        NumberAnimation {
                            duration: root.eyesOpen ? 90 : 140
                            easing.type: Easing.OutCubic
                        }
                    }
                    Behavior on radius { NumberAnimation { duration: 100 } }
                    Behavior on opacity { NumberAnimation { duration: 120 } }
                }
            }
        }

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            anchors.top: eyes.bottom
            anchors.topMargin: 9
            text: "▁▁▁"
            color: theme ? theme.accentOrange : "#FF7D27"
            opacity: 0.28
            font.family: theme ? theme.fontMono : "monospace"
            font.pixelSize: 11
        }

        Rectangle {
            anchors.horizontalCenter: parent.horizontalCenter
            anchors.bottom: parent.bottom
            width: 18
            height: 1
            color: theme ? theme.accentOrange : "#FF7D27"
            opacity: 0.45
        }
    }

    Text {
        id: label
        anchors.top: chip.bottom
        anchors.topMargin: 8
        anchors.horizontalCenter: parent.horizontalCenter
        text: root.rootLabel
        color: theme ? theme.accentOrange : "#FF7D27"
        opacity: 0.72
        font.family: theme ? theme.fontMono : "monospace"
        font.pixelSize: 11
    }

    Text {
        anchors.top: label.bottom
        anchors.topMargin: 3
        anchors.horizontalCenter: parent.horizontalCenter
        text: root.statsText
        color: theme ? theme.accentOrange : "#FF7D27"
        opacity: 0.42
        font.family: theme ? theme.fontMono : "monospace"
        font.pixelSize: 9
    }

    SequentialAnimation {
        id: activityFlash
        NumberAnimation { target: halo; property: "opacity"; to: 0.42; duration: 80 }
        NumberAnimation { target: halo; property: "opacity"; to: 0; duration: 420; easing.type: Easing.OutCubic }
    }
}
