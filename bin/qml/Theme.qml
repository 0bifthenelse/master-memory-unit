import QtQuick 6.0

QtObject {
    // ── Single-source theme: black background, #FF7D27 for all accents ─────
    //   Variations are achieved via opacity/alpha blending of #ff7d27
    //   over black; no other base hue is introduced.
    readonly property color bgDeep:        "#000000"
    readonly property color bgSurface:     "#000000"
    readonly property color bgElevated:    "#000000"
    readonly property color accentCyan:    "#FF7D27"
    readonly property color accentGreen:   "#FF7D27"
    readonly property color textPrimary:   "#FF7D27"
    readonly property color textMuted:     "#FF7D27"
    readonly property color accentOrange:  "#FF7D27"
    readonly property color accentAmber:   "#FF7D27"
    readonly property color accentViolet:  "#FF7D27"
    readonly property color accentRed:     "#FF7D27"
    readonly property color spokeIdle:     "#000000"

    // ── Shared pulse animation language (active lanes + selected blocks) ───
    //   One breathing cycle drives every pulsating element in the app; see
    //   window.pulsePhase in main.qml for the monotonic driver. Consumers
    //   derive `breathe = (1 - cos(phase * 2π)) / 2` themselves so the same
    //   ease-in-out sine shape (matching the HTML reference's
    //   `@keyframes lanePulse`/`laneGlow`, 1.8s ease-in-out infinite) is
    //   reused everywhere without duplicating easing math per component.
    readonly property int pulseDurationMs:        1800
    readonly property real laneOpacityMin:        0.55
    readonly property real laneOpacityMax:        1.0
    readonly property real laneInactiveOpacity:   0.5
    readonly property real laneGlowRadiusMax:     6
    readonly property real laneActiveLineWidth:   2.0
    readonly property real laneInactiveLineWidth: 1.0
    readonly property real selectedFillMin:       0.10
    readonly property real selectedFillMax:       0.20

    // ── Mechanical root carousel ───────────────────────────────────────────
    readonly property int  carouselDurationMs: 360
    readonly property real carouselRearScale: 0.66
    readonly property real carouselRearOpacity: 0.42

    // ── Typography (unchanged) ─────────────────────────────────────────────
    readonly property string fontDisplay:  "Orbitron"
    readonly property string fontMono:     "JetBrains Mono"
    readonly property string fontUi:       "Inter"
}
