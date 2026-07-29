import QtQuick 6.0

/// Lane connecting the robot face boundary to a root-namespace block
/// boundary. Endpoints are supplied pre-resolved (main.qml performs the
/// segment/rectangle boundary intersection so the stroke never crosses into
/// component interiors); this component owns paint and recent-I/O pulsation.
///
/// `pulsePhase` is one externally-driven elapsed-time clock. Every active lane
/// derives its breathing value from it, so concurrent roots animate without
/// per-lane timers or frame-count-dependent state.
Item {
    id: root

    property point startPos: Qt.point(0, 0)
    property point endPos: Qt.point(0, 0)
    property bool selected: false
    // A qualifying read/write occurred recursively beneath this root during
    // the model's trailing activity window.
    property bool activeLane: false
    property bool recentActivity: false
    property var theme: null
    property real pulsePhase: 0

    // Ease-in-out sine breathing value reconstructed from the monotonic
    // sawtooth phase: 0 at phase 0/1, 1 at phase 0.5. Matches the HTML
    // reference's `50% { opacity: 0.55 }` midpoint exactly.
    readonly property real breathe: (1 - Math.cos(pulsePhase * 2 * Math.PI)) / 2

    readonly property real opacityMin: theme ? theme.laneOpacityMin : 0.55
    readonly property real opacityMax: theme ? theme.laneOpacityMax : 1.0
    readonly property real inactiveOpacity: theme ? theme.laneInactiveOpacity : 0.5
    readonly property real glowMax: theme ? theme.laneGlowRadiusMax : 6
    readonly property real activeWidth: theme ? theme.laneActiveLineWidth : 2.0
    readonly property real inactiveWidth: theme ? theme.laneInactiveLineWidth : 1.0

    property real activityLevel: activeLane ? 1 : 0
    property real activeOpacity: opacityMin + (opacityMax - opacityMin) * (1 - breathe)
    property real lineWidth: inactiveWidth + (activeWidth - inactiveWidth) * activityLevel
    property real lineOpacity: inactiveOpacity
        + (activeOpacity - inactiveOpacity) * activityLevel
    property real glowRadius: glowMax * breathe * activityLevel

    Behavior on activityLevel {
        NumberAnimation { duration: 240; easing.type: Easing.InOutCubic }
    }

    Canvas {
        id: canvas
        anchors.fill: parent
        renderStrategy: Canvas.Threaded
        onPaint: {
            var ctx = getContext("2d");
            ctx.clearRect(0, 0, width, height);
            var strokeColor = root.theme ? root.theme.accentOrange : "#FF7D27";

            // Glow: a handful of wider, fainter passes beneath the crisp
            // core stroke approximate a radial glow without a blur effect
            // dependency. Radius and intensity both come from `breathe`,
            // so the glow pulses in lockstep with the core opacity.
            if (root.glowRadius > 0.15) {
                var glowPasses = 3;
                for (var i = glowPasses; i >= 1; i--) {
                    var t = i / glowPasses;
                    ctx.beginPath();
                    ctx.moveTo(root.startPos.x, root.startPos.y);
                    ctx.lineTo(root.endPos.x, root.endPos.y);
                    ctx.lineWidth = root.lineWidth + root.glowRadius * 2 * t;
                    ctx.strokeStyle = strokeColor;
                    ctx.globalAlpha = (root.lineOpacity * 0.28 / glowPasses) * (1 - t) + root.lineOpacity * 0.05;
                    ctx.lineCap = "round";
                    ctx.stroke();
                }
            }

            ctx.beginPath();
            ctx.moveTo(root.startPos.x, root.startPos.y);
            ctx.lineTo(root.endPos.x, root.endPos.y);
            ctx.lineWidth = root.lineWidth;
            ctx.strokeStyle = strokeColor;
            ctx.globalAlpha = root.lineOpacity;
            ctx.lineCap = "round";
            ctx.stroke();
        }
    }

    onLineWidthChanged: canvas.requestPaint()
    onLineOpacityChanged: canvas.requestPaint()
    onGlowRadiusChanged: canvas.requestPaint()
    onStartPosChanged: canvas.requestPaint()
    onEndPosChanged: canvas.requestPaint()
    onActiveLaneChanged: canvas.requestPaint()
}
