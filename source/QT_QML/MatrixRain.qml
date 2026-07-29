import QtQuick 6.4
import QtQuick.Window 6.0

/// Deterministic, stateful background rain. Each delegate owns its phase so
/// resize and foreground updates never respawn the field.
Item {
    id: root

    property var theme: null
    property bool animationEnabled: true
    property bool frameProbeEnabled: false
    readonly property real maximumDeltaSeconds: 0.05
    readonly property color streamColor: theme ? theme.accentOrange : "#FF7D27"
    readonly property string streamFontFamily: theme ? theme.fontMono : "monospace"
    readonly property bool windowRenderable: !root.Window.window
        || (root.Window.window.visibility !== Window.Hidden
            && root.Window.window.visibility !== Window.Minimized)
    readonly property bool driverRunning: frameDriver.running
    readonly property int animationDriverCount: 1
    property int probeFrameCount: 0
    property real probeElapsedSeconds: 0
    property real probeMaximumRawDelta: 0
    property real probeMaximumAppliedDelta: 0
    // Live FPS monitor: reported once every ~2s of elapsed run time so a
    // long-running headless/live session can be watched for stuttering as
    // it happens, not just judged by an end-of-run aggregate that can
    // average away a real recurring hitch. Grep stderr for "MMU_FPS".
    property real probeLastReportTime: 0
    property int probeLastReportFrameCount: 0
    readonly property real fpsReportIntervalSeconds: 2.0
    property var columns: [
        { x: 0.03, phase: 0.07, duration: 11000, opacity: 0.10,
          text: "0x9c1d\nvec::771b\nΔ0.021\nmem::4f2a\nsha·a09e\n0x00e4\nrecall+3\nnode::882\n0xffab\nepisodic·07\nweight-0.4" },
        { x: 0.17, phase: 0.61, duration: 13200, opacity: 0.07,
          text: "plan-step\n0x5f01\ncortex::t9\n0x0c88\ntool::call\n0x3a4b\nreasoning\n0x91d0\ngraph+7\ncache::ok" },
        { x: 0.31, phase: 0.32, duration: 9600, opacity: 0.09,
          text: "episodic\n0x7710\n2026-07-27\n0x00f9\npinned+1\n0x4c3e\nrecall·ok\n0x881a\nsnapshot\n0x209b" },
        { x: 0.48, phase: 0.78, duration: 12400, opacity: 0.06,
          text: "root::master\nindex+1\n0x72af\nrevision\nsha·41c9\nread::ok\n0x10e2\nnamespace\n0xaf07\nrecord+8" },
        { x: 0.63, phase: 0.18, duration: 14300, opacity: 0.08,
          text: "e5-large\n0x66aa\nclip-b32\n0x0192\nresidual\n0xabcd\ntensor+9\n0x5510\nembed·ok" },
        { x: 0.78, phase: 0.49, duration: 11800, opacity: 0.07,
          text: "cold-2025\n0x00a1\narchive\n0x7f21\nsnapshot+4\n0x9c02\nsha·77ab\ncompact\n0x441e" },
        { x: 0.91, phase: 0.87, duration: 9100, opacity: 0.09,
          text: "kv-hot\n0x3391\nprefetch\n0x0abc\npurge?\n0x77d0\norphan\n0x0021\ncache+2" }
    ]

    clip: true

    Repeater {
        id: streamRepeater
        model: root.columns

        delegate: Text {
            id: stream
            required property var modelData
            property real phase: modelData.phase

            x: Math.round(root.width * modelData.x)
            y: phase * (root.height + implicitHeight) - implicitHeight
            width: 92
            text: modelData.text
            color: root.streamColor
            opacity: modelData.opacity
            font.family: root.streamFontFamily
            font.pixelSize: 10
            lineHeight: 1.55
            lineHeightMode: Text.ProportionalHeight
            renderType: Text.NativeRendering

        }
    }

    FrameAnimation {
        id: frameDriver
        running: root.animationEnabled
            && root.visible
            && root.windowRenderable
            && root.width > 0
            && root.height > 0
        onTriggered: root.advanceFrame(frameTime)
    }

    function advanceFrame(rawDeltaSeconds) {
        if (!isFinite(rawDeltaSeconds) || rawDeltaSeconds <= 0) return;
        var deltaSeconds = Math.min(rawDeltaSeconds, root.maximumDeltaSeconds);

        if (root.frameProbeEnabled) {
            root.probeFrameCount++;
            root.probeElapsedSeconds += rawDeltaSeconds;
            root.probeMaximumRawDelta = Math.max(root.probeMaximumRawDelta, rawDeltaSeconds);
            root.probeMaximumAppliedDelta = Math.max(root.probeMaximumAppliedDelta, deltaSeconds);
            // Any single frame gap wide enough to be a perceptible hitch
            // (>30ms, i.e. worse than one missed frame at 60fps) gets a
            // timestamped log line so a live/headless run can pinpoint
            // *when* stalls happen, not just the worst one over the whole
            // run. Grep stderr for "MMU_STALL".
            if (rawDeltaSeconds > 0.03) {
                console.warn("MMU_STALL t=" + root.probeElapsedSeconds.toFixed(3)
                    + "s delta=" + (rawDeltaSeconds * 1000).toFixed(1) + "ms");
            }
            if (root.probeElapsedSeconds - root.probeLastReportTime >= root.fpsReportIntervalSeconds) {
                var windowFrames = root.probeFrameCount - root.probeLastReportFrameCount;
                var windowSeconds = root.probeElapsedSeconds - root.probeLastReportTime;
                var windowFps = windowSeconds > 0 ? windowFrames / windowSeconds : 0;
                console.warn("MMU_FPS t=" + root.probeElapsedSeconds.toFixed(1)
                    + "s fps=" + windowFps.toFixed(1)
                    + " frames=" + windowFrames);
                root.probeLastReportTime = root.probeElapsedSeconds;
                root.probeLastReportFrameCount = root.probeFrameCount;
            }
        }

        for (var i = 0; i < streamRepeater.count; i++) {
            var stream = streamRepeater.itemAt(i);
            if (!stream) continue;
            stream.phase = (stream.phase
                            + deltaSeconds * 1000 / stream.modelData.duration) % 1.0;
        }
    }

    function resetFrameProbe() {
        probeFrameCount = 0;
        probeElapsedSeconds = 0;
        probeMaximumRawDelta = 0;
        probeMaximumAppliedDelta = 0;
        probeLastReportTime = 0;
        probeLastReportFrameCount = 0;
    }

    function frameStats() {
        return {
            driverCount: animationDriverCount,
            driverRunning: driverRunning,
            frameCount: probeFrameCount,
            elapsedSeconds: probeElapsedSeconds,
            averageFps: probeElapsedSeconds > 0 ? probeFrameCount / probeElapsedSeconds : 0,
            maximumRawDelta: probeMaximumRawDelta,
            maximumAppliedDelta: probeMaximumAppliedDelta
        };
    }

    function snapshot() {
        var phases = [];
        for (var i = 0; i < streamRepeater.count; i++) {
            var stream = streamRepeater.itemAt(i);
            if (stream) phases.push(stream.phase);
        }
        return phases;
    }
}
