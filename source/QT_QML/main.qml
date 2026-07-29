import QtQuick 6.0
import QtQuick.Window 6.0
import QtQuick.Controls 6.0
import MemoryModel 1.0

ApplicationWindow {
    id: window

    visible: true
    visibility: headless ? Window.Windowed : Window.FullScreen
    width: headlessSize.width
    height: headlessSize.height
    minimumWidth: 520
    minimumHeight: 360
    color: theme.bgDeep
    title: "MMU·CORTEX"

    MemoryModel { id: memoryModel }
    property QtObject theme: Theme {}

    property var applicationArguments: Qt.application.arguments
    property bool headless: hasArgument("--headless")
    property size headlessSize: parseSize(argumentValue("--headless-size="), Qt.size(1280, 800))
    property string screenshotPath: argumentValue("--headless-screenshot=")
    property string headlessKeys: argumentValue("--headless-keys=")
    property int headlessWaitMs: Math.max(50, parseInt(argumentValue("--headless-wait-ms=") || "250"))
    property bool animationsEnabled: !hasArgument("--no-animation")
    property bool frameProbeEnabled: hasArgument("--dev-frame-probe")
        && memoryModel.development_build()
    property string viewerProbePath: argumentValue("--dev-viewer-probe=")
    property bool viewerProbeEnabled: headless && viewerProbePath.length > 0
    property bool headlessStarted: false

    property var categories: []
    property var allCategories: []
    property string recentRootSignature: ""
    property var categoryEntries: ({})
    property bool categoryTransitionActive: false
    property string selectedPath: ""
    property int treeRevision: 0
    property string currentContainer: ""
    property bool inspectVisible: true
    property bool filterActive: false
    property string filterText: ""
    property var stats: ({})
    property string lastActivityType: ""
    property string lastActivityPath: ""
    property bool eyesActive: false
    property var recentRoots: []

    // The carousel owns root selection. `selectedRootIndex` is the only
    // settled selected-root position; queued navigation is represented as
    // signed pending steps and never as a second selected item.
    property int selectedRootIndex: 0
    property real carouselOffset: 0
    property int pendingNavigationSteps: 0
    property int activeNavigationStep: 0
    readonly property bool carouselAnimating: carouselAnimation.running
    readonly property real carouselStep: categories.length > 0
        ? (2 * Math.PI) / categories.length : 0
    readonly property real selectedAnchorAngle: Math.PI / 2
    property int carouselFrameCount: 0
    property double carouselFirstFrameMs: 0
    property double carouselLastFrameMs: 0
    property real carouselMaximumFrameDeltaMs: 0
    property var lastCarouselFrameStats: ({
        frameCount: 0, averageFps: 0, maximumFrameDeltaMs: 0, durationMs: 0
    })
    onCarouselOffsetChanged: {
        if (activeNavigationStep === 0) return;
        var now = Date.now();
        if (carouselFrameCount === 0) {
            carouselFirstFrameMs = now;
        } else {
            carouselMaximumFrameDeltaMs = Math.max(
                carouselMaximumFrameDeltaMs, now - carouselLastFrameMs);
        }
        carouselLastFrameMs = now;
        carouselFrameCount++;
    }

    property real visualTop: 42
    property real visualBottom: statusBar.y - 8
    property real centerX: width / 2
    property real centerY: visualTop + Math.max(0, visualBottom - visualTop) * 0.44
    property real layoutMargin: width < 720 ? 10 : 18
    property real rootBlockMinHeight: 40
    property int groupRowLimit: width < 720 ? 0 : (height < 560 ? 1 : 3)
    property size ellipseRadii: computeEllipseRadii(width, height, visualTop, visualBottom,
                                                    categories.length)
    property real pulsePhase: 0
    NumberAnimation on pulsePhase {
        from: 0; to: 1
        duration: theme.pulseDurationMs
        loops: Animation.Infinite
        running: window.animationsEnabled
    }
    property var activeRootLanes: []

    NumberAnimation {
        id: carouselAnimation
        target: window
        property: "carouselOffset"
        duration: theme.carouselDurationMs
        // Start at roughly twice the average speed, then ease into the target.
        easing.type: Easing.OutCubic
        onFinished: window.finishCarouselStep()
    }

    function hasArgument(value) {
        return applicationArguments.indexOf(value) >= 0;
    }

    function argumentValue(prefix) {
        for (var i = 0; i < applicationArguments.length; i++) {
            if (applicationArguments[i].indexOf(prefix) === 0)
                return applicationArguments[i].slice(prefix.length);
        }
        return "";
    }

    function parseSize(value, fallback) {
        var parts = value.split("x");
        if (parts.length !== 2) return fallback;
        var w = parseInt(parts[0]);
        var h = parseInt(parts[1]);
        if (!isFinite(w) || !isFinite(h) || w < 320 || h < 240) return fallback;
        return Qt.size(w, h);
    }

    function normalizedRootIndex(index) {
        if (categories.length === 0) return 0;
        var value = index % categories.length;
        return value < 0 ? value + categories.length : value;
    }

    /// Every folder uses one angular model. The settled selected index is
    /// exactly at the ellipse's bottom point (pi/2); `carouselOffset` is the
    /// shared in-flight rotation applied to every folder.
    function carouselAngle(index) {
        return selectedAnchorAngle
            + (index - selectedRootIndex) * carouselStep
            + carouselOffset;
    }

    function ellipsePoint(cx, cy, rx, ry, angleRad) {
        return Qt.point(cx + rx * Math.cos(angleRad), cy + ry * Math.sin(angleRad));
    }

    function categoryBlockWidth() {
        return window.width < 720 ? 120 : 168;
    }

    function categoryBlockHeight(index) {
        var item = categoryRepeater.itemAt(index);
        return item ? item.height : 60;
    }

    function categoryDepth(index) {
        return (Math.sin(carouselAngle(index)) + 1) / 2;
    }

    function categoryScale(index) {
        return (theme ? theme.carouselRearScale : 0.66)
            + (1 - (theme ? theme.carouselRearScale : 0.66)) * categoryDepth(index);
    }

    function categoryOpacity(index) {
        return (theme ? theme.carouselRearOpacity : 0.42)
            + (1 - (theme ? theme.carouselRearOpacity : 0.42)) * categoryDepth(index);
    }

    /// The ellipse remains centered on the robot and wholly inside the scene.
    /// Its radii are derived from viewport geometry and folder count; no root
    /// owns hard-coded coordinates.
    function computeEllipseRadii(w, h, top, bottom, count) {
        var blockWidth = categoryBlockWidth();
        var maxRx = Math.max(1, w / 2 - layoutMargin - blockWidth / 2);
        var maxRy = Math.max(1, Math.min(centerY - top - 34,
                                        bottom - centerY - 42));
        var rx = Math.min(maxRx, Math.max(150, w * 0.42));
        var ry = Math.min(maxRy, Math.max(104, (bottom - top) * 0.29));

        // For larger root sets, use all available horizontal radius. Scaling
        // at the rear supplies the remaining visual separation.
        if (count > 8) rx = maxRx;
        return Qt.size(rx, ry);
    }

    function categoryAnchor(index) {
        if (index < 0 || index >= categories.length)
            return Qt.point(centerX, centerY);
        return ellipsePoint(centerX, centerY, ellipseRadii.width,
                            ellipseRadii.height, carouselAngle(index));
    }

    /// Visual rectangle after deterministic depth scaling. Delegates use a
    /// top-left transform origin, so this is also the exact painted geometry.
    function categoryBlockRect(index) {
        var anchor = categoryAnchor(index);
        var scale = categoryScale(index);
        var w = categoryBlockWidth() * scale;
        var h = Math.max(rootBlockMinHeight, categoryBlockHeight(index)) * scale;
        return Qt.rect(anchor.x - w / 2, anchor.y - h / 2, w, h);
    }

    function categoryBlockCenter(index) {
        var r = categoryBlockRect(index);
        return Qt.point(r.x + r.width / 2, r.y + r.height / 2);
    }

    /// Segment/rectangle boundary intersection: the point where the ray
    /// from `center` toward `towardPoint` crosses the axis-aligned
    /// rectangle's edge (half-extents `halfSize`). Reused for both the
    /// robot face boundary and every root-namespace block boundary so
    /// lanes never cross into component interiors.
    function rectBoundaryPoint(center, halfSize, towardPoint) {
        var dx = towardPoint.x - center.x;
        var dy = towardPoint.y - center.y;
        if (dx === 0 && dy === 0) return Qt.point(center.x, center.y);
        var scaleX = dx !== 0 ? halfSize.width / Math.abs(dx) : Number.POSITIVE_INFINITY;
        var scaleY = dy !== 0 ? halfSize.height / Math.abs(dy) : Number.POSITIVE_INFINITY;
        var scale = Math.min(scaleX, scaleY, 1.0);
        return Qt.point(center.x + dx * scale, center.y + dy * scale);
    }

    readonly property point robotFaceCenter: Qt.point(
        rootHub.x + rootHub.width / 2,
        rootHub.y + rootHub.height / 2 + rootHub.scale * (rootHub.faceCenter.y - rootHub.height / 2))
    readonly property size robotFaceHalfSize: Qt.size(
        rootHub.faceHalfSize.width * rootHub.scale,
        rootHub.faceHalfSize.height * rootHub.scale)

    /// Derives both lane endpoints from the FINAL elliptical block
    /// position (post-clamp) and the robot face's real boundary, per
    /// component -- never center-to-center.
    function laneEndpoints(index) {
        var rect = categoryBlockRect(index);
        var blockCenter = Qt.point(rect.x + rect.width / 2, rect.y + rect.height / 2);
        var blockHalf = Qt.size(rect.width / 2, rect.height / 2);
        var start = rectBoundaryPoint(robotFaceCenter, robotFaceHalfSize, blockCenter);
        var end = rectBoundaryPoint(blockCenter, blockHalf, robotFaceCenter);
        return { start: start, end: end };
    }

    function rootIndexForPath(path) {
        var rootPath = path ? path.split('/')[0] : "";
        for (var i = 0; i < categories.length; i++) {
            if (categories[i].path === rootPath) return i;
        }
        return -1;
    }

    function selectedRootPath() {
        return categories.length > 0
            ? categories[normalizedRootIndex(selectedRootIndex)].path : "";
    }

    function visualCategory(category, departing, entering) {
        return {
            name: category.name,
            path: category.path,
            childCount: category.childCount,
            depth: category.depth,
            kind: category.kind,
            contentBytes: category.contentBytes,
            recursiveRecordCount: category.recursiveRecordCount,
            tokenEstimate: category.tokenEstimate,
            expanded: category.expanded,
            departing: departing,
            entering: entering
        };
    }

    function rebuildCategoryData(changedRoots) {
        var previouslySelectedRoot = selectedRootPath() || currentContainer;
        var incoming = memoryModel.top_level_categories();
        incoming = incoming ? incoming.slice() : [];
        incoming.sort(function(left, right) {
            return left.path < right.path ? -1 : (left.path > right.path ? 1 : 0);
        });
        var previousByPath = {};
        for (var previousIndex = 0; previousIndex < categories.length; previousIndex++) {
            if (!categories[previousIndex].departing)
                previousByPath[categories[previousIndex].path] = categories[previousIndex];
        }
        var incomingByPath = {};
        for (var incomingIndex = 0; incomingIndex < incoming.length; incomingIndex++)
            incomingByPath[incoming[incomingIndex].path] = incoming[incomingIndex];
        var paths = Object.keys(previousByPath);
        for (var pathIndex = 0; pathIndex < incoming.length; pathIndex++) {
            if (paths.indexOf(incoming[pathIndex].path) < 0)
                paths.push(incoming[pathIndex].path);
        }
        paths.sort();
        var merged = [];
        var topologyChanged = false;
        for (var mergedIndex = 0; mergedIndex < paths.length; mergedIndex++) {
            var path = paths[mergedIndex];
            if (incomingByPath[path]) {
                var entering = !previousByPath[path];
                merged.push(visualCategory(incomingByPath[path], false, entering));
                topologyChanged = topologyChanged || entering;
            } else {
                merged.push(visualCategory(previousByPath[path], true, false));
                topologyChanged = true;
            }
        }
        allCategories = incoming;
        categories = merged;
        var restoredIndex = rootIndexForPath(previouslySelectedRoot || currentContainer);
        selectedRootIndex = restoredIndex >= 0 ? restoredIndex : 0;
        if (previouslySelectedRoot && restoredIndex < 0 && categories.length > 0)
            console.info("MMU folder selection fallback: "
                         + previouslySelectedRoot + " -> " + categories[0].path);

        var refreshAll = !changedRoots;
        var changed = {};
        if (changedRoots) {
            for (var changedIndex = 0; changedIndex < changedRoots.length; changedIndex++)
                changed[changedRoots[changedIndex]] = true;
        }
        var rebuilt = {};
        for (var i = 0; i < categories.length; i++) {
            var categoryPath = categories[i].path;
            rebuilt[categoryPath] = incomingByPath[categoryPath]
                && (refreshAll || changed[categoryPath] || !categoryEntries[categoryPath])
                ? memoryModel.entries_for_category(categoryPath)
                : (categoryEntries[categoryPath] || []);
        }
        categoryEntries = rebuilt;
        categoryTransitionActive = topologyChanged;
        if (topologyChanged) categoryTransitionCleanup.restart();
    }

    function refreshCurrentCategory() {
        var rootPath = selectedRootPath();
        if (!rootPath) return;
        var updated = {};
        var paths = Object.keys(categoryEntries);
        for (var i = 0; i < paths.length; i++)
            updated[paths[i]] = paths[i] === rootPath
                ? memoryModel.entries_for_category(rootPath) : categoryEntries[paths[i]];
        categoryEntries = updated;
    }

    Timer {
        id: categoryTransitionCleanup
        interval: 360
        repeat: false
        onTriggered: {
            categories = allCategories.map(function(category) {
                return visualCategory(category, false, false);
            });
            categoryTransitionActive = false;
            var restoredIndex = rootIndexForPath(currentContainer || selectedRootPath());
            selectedRootIndex = restoredIndex >= 0 ? restoredIndex : 0;
        }
    }

    function requestCarouselStep(step) {
        if (categories.length < 2 || step === 0) return;
        pendingNavigationSteps += step < 0 ? -1 : 1;
        if (!carouselAnimation.running) beginNextCarouselStep();
    }

    function beginNextCarouselStep() {
        if (pendingNavigationSteps === 0 || categories.length < 2) {
            activeNavigationStep = 0;
            keyHandler.forceActiveFocus();
            return;
        }
        activeNavigationStep = pendingNavigationSteps > 0 ? 1 : -1;
        pendingNavigationSteps -= activeNavigationStep;
        carouselFrameCount = 0;
        carouselFirstFrameMs = 0;
        carouselLastFrameMs = 0;
        carouselMaximumFrameDeltaMs = 0;
        carouselAnimation.from = 0;
        carouselAnimation.to = -activeNavigationStep * carouselStep;
        if (animationsEnabled) {
            carouselAnimation.start();
        } else {
            carouselOffset = carouselAnimation.to;
            finishCarouselStep();
        }
    }

    function finishCarouselStep() {
        if (activeNavigationStep === 0) return;
        var durationMs = Math.max(0, carouselLastFrameMs - carouselFirstFrameMs);
        lastCarouselFrameStats = {
            frameCount: carouselFrameCount,
            averageFps: durationMs > 0 && carouselFrameCount > 1
                ? (carouselFrameCount - 1) * 1000 / durationMs : 0,
            maximumFrameDeltaMs: carouselMaximumFrameDeltaMs,
            durationMs: durationMs
        };
        selectedRootIndex = normalizedRootIndex(selectedRootIndex + activeNavigationStep);
        carouselOffset = 0;
        var rootPath = selectedRootPath();
        memoryModel.select_root_entry(rootPath);
        activeNavigationStep = 0;
        Qt.callLater(beginNextCarouselStep);
    }

    Component.onCompleted: {
        memoryModel.load_root();
        rebuildCategoryData();
        if (categories.length > 0)
            memoryModel.select_root_entry(selectedRootPath());
        stats = memoryModel.get_stats();
        keyHandler.forceActiveFocus();
    }

    Connections {
        target: memoryModel

        function onTree_changed() {
            treeRevision++;
            refreshCurrentCategory();
        }

        function onReconciliation_applied(generation, changedRoots, changedNodes) {
            treeRevision = generation;
            rebuildCategoryData(changedRoots);
            if (!selectedPath && categories.length > 0)
                memoryModel.select_root_entry(selectedRootPath());
            if (headless && !headlessStarted) {
                headlessStarted = true;
                headlessStart.start();
            }
        }

        function onSelected_path_changed(path) {
            selectedPath = path;
            currentContainer = path ? path.split('/')[0] : "";
        }
        function onActivity_event(path, eventType, activityRoot) {
            lastActivityType = eventType;
            lastActivityPath = path;
            rootHub.triggerDeploy(path, eventType);
            rootHub.pulseActivity();
        }

        function onStats_changed() {
            stats = memoryModel.get_stats();
        }

        function onContent_view_ready(result) {
            memoryContentDialog.showResult(result);
        }
    }

    Timer {
        interval: 50
        running: true
        repeat: true
        onTriggered: {
            memoryModel.drain_reconciliation();
            var filesystemBatches = memoryModel.drain_filesystem();
            var activityBatches = memoryModel.drain_activity();
            var nextRecentRoots = memoryModel.recent_roots();
            activeRootLanes = nextRecentRoots;
            eyesActive = memoryModel.has_recent_io();
            var nextSignature = nextRecentRoots.join("|");
            if (nextSignature !== recentRootSignature) {
                recentRoots = nextRecentRoots;
                recentRootSignature = nextSignature;
            }
            if (filesystemBatches > 0
                    || (activityBatches > 0 && memoryModel.get_stats().needsRefresh))
                refreshTimer.restart();
        }
    }

    Timer {
        id: refreshTimer
        interval: 50
        repeat: false
        onTriggered: memoryModel.refresh_async()
    }

    function inspectSelectedMemory() {
        var detail = memoryModel.selected_detail();
        if (!selectedPath || detail.kind !== "MEMORY") {
            memoryContentDialog.showError(selectedPath, "Select a memory file");
            return;
        }
        memoryContentDialog.openLoading(selectedPath);
        memoryModel.request_selected_content();
    }

    function activateSelected() {
        var detail = memoryModel.selected_detail();
        if (detail.kind === "MEMORY")
            inspectSelectedMemory();
        else if (selectedPath)
            memoryModel.toggle_expand(selectedPath);
    }

    function handleKeyCode(key) {
        if (filterActive && key !== Qt.Key_Escape && key !== Qt.Key_Return && key !== Qt.Key_Enter)
            return false;
        switch (key) {
        case Qt.Key_J:
        case Qt.Key_Down:
            memoryModel.move_down_in_root(selectedRootPath());
            return true;
        case Qt.Key_K:
        case Qt.Key_Up:
            memoryModel.move_up_in_root(selectedRootPath());
            return true;
        case Qt.Key_H:
        case Qt.Key_Left:
            requestCarouselStep(1);
            return true;
        case Qt.Key_L:
        case Qt.Key_Right:
            requestCarouselStep(-1);
            return true;
        case Qt.Key_Return:
        case Qt.Key_Enter:
        case Qt.Key_D:
            activateSelected();
            return true;
        case Qt.Key_Slash:
            filterActive = true;
            return true;
        case Qt.Key_R:
            memoryModel.refresh();
            return true;
        case Qt.Key_A:
            animationsEnabled = !animationsEnabled;
            return true;
        case Qt.Key_Q:
            if (!headless) Qt.quit();
            return true;
        case Qt.Key_Escape:
            if (filterActive) {
                filterActive = false;
                filterText = "";
                memoryModel.filter("");
            }
            return true;
        }
        return false;
    }

    function handleKeyEvent(event) {
        if (!filterActive)
            return handleKeyCode(event.key);
        if (event.key === Qt.Key_Escape) {
            filterActive = false;
            filterText = "";
            memoryModel.filter("");
            return true;
        }
        if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            filterActive = false;
            return true;
        }
        if (event.key === Qt.Key_Backspace) {
            filterText = filterText.slice(0, Math.max(0, filterText.length - 1));
            memoryModel.filter(filterText);
            return true;
        }
        if (event.text && event.text.length > 0 && event.text.charCodeAt(0) >= 32) {
            filterText += event.text;
            memoryModel.filter(filterText);
            return true;
        }
        return false;
    }

    Item {
        id: keyHandler
        anchors.fill: parent
        focus: true
        Keys.onPressed: function(event) {
            event.accepted = window.handleKeyEvent(event);
        }
    }

    Loader {
        id: headlessKeyDriver
        active: window.headless
        source: "HeadlessKeyDriver.qml"
    }


    MemoryContentDialog {
        id: memoryContentDialog
        hostWindow: window
        keyReturnTarget: keyHandler
        theme: window.theme
    }


    Item {
        id: scene
        anchors.fill: parent

    Rectangle {
        anchors.fill: parent
        color: theme.bgDeep
    }

    MatrixRain {
        id: matrixRain
        anchors.fill: parent
        anchors.bottomMargin: statusBar.height
        theme: window.theme
        frameProbeEnabled: window.frameProbeEnabled
        animationEnabled: window.animationsEnabled
        z: 0
    }

    Rectangle {
        anchors.fill: parent
        anchors.margins: 8
        anchors.bottomMargin: statusBar.height + 7
        color: "transparent"
        border.color: theme.accentOrange
        border.width: 1
        opacity: 0.24
        z: 1
    }

    Text {
        x: 22
        y: 14
        text: "MEMORY MAP"
        color: theme.accentOrange
        opacity: 0.82
        font.family: theme.fontMono
        font.pixelSize: 11
        font.letterSpacing: 2
        z: 4
    }

    Text {
        anchors.right: parent.right
        anchors.rightMargin: 22
        y: 14
        width: Math.max(180, parent.width * 0.46)
        text: "master memory unit mcp  ·  master short memory unit mcp"
        horizontalAlignment: Text.AlignRight
        elide: Text.ElideLeft
        color: theme.accentOrange
        opacity: 0.42
        font.family: theme.fontMono
        font.pixelSize: 9
        z: 4
    }

    Item {
        id: spokesLayer
        anchors.fill: parent
        z: 1
        Repeater {
            id: spokeRepeater
            model: categories.length
            Spoke {
                width: spokesLayer.width
                height: spokesLayer.height
                startPos: window.laneEndpoints(index).start
                endPos: window.laneEndpoints(index).end
                selected: index === window.selectedRootIndex
                activeLane: !window.categories[index].departing
                    && window.activeRootLanes.indexOf(window.categories[index].path) >= 0
                recentActivity: !window.categories[index].departing
                    && window.recentRoots.indexOf(window.categories[index].path) >= 0
                opacity: window.categories[index].departing ? 0 : 1
                Behavior on opacity {
                    enabled: window.animationsEnabled
                    NumberAnimation { duration: 300; easing.type: Easing.InOutCubic }
                }
                theme: window.theme
                pulsePhase: window.pulsePhase
            }
        }
    }

    Repeater {
        id: categoryRepeater
        model: categories
        CategoryGroup {
            property bool entryReady: !modelData.entering
            Component.onCompleted: {
                if (modelData.entering) Qt.callLater(function() { entryReady = true; });
            }
            category: modelData
            entries: window.categoryEntries[modelData.path] || []
            theme: window.theme
            isHighlighted: !modelData.departing && index === window.selectedRootIndex
            isRootSelected: !modelData.departing && index === window.selectedRootIndex
            width: window.categoryBlockWidth()
            selectedEntryPath: window.selectedPath
            maxVisibleEntries: window.groupRowLimit
            pulsePhase: window.pulsePhase
            transformOrigin: Item.TopLeft
            scale: modelData.departing || !entryReady
                ? window.categoryScale(index) * 0.82 : window.categoryScale(index)
            opacity: modelData.departing || !entryReady ? 0 : window.categoryOpacity(index)
            x: window.categoryBlockRect(index).x
            y: window.categoryBlockRect(index).y
            z: 2 + window.categoryDepth(index) * 2
            Behavior on x {
                enabled: window.animationsEnabled && window.categoryTransitionActive
                NumberAnimation { duration: 320; easing.type: Easing.InOutCubic }
            }
            Behavior on y {
                enabled: window.animationsEnabled && window.categoryTransitionActive
                NumberAnimation { duration: 320; easing.type: Easing.InOutCubic }
            }
            Behavior on scale {
                enabled: window.animationsEnabled && window.categoryTransitionActive
                NumberAnimation { duration: 300; easing.type: Easing.InOutCubic }
            }
            Behavior on opacity {
                enabled: window.animationsEnabled && window.categoryTransitionActive
                NumberAnimation { duration: 300; easing.type: Easing.InOutCubic }
            }
        }
    }

    RootHub {
        id: rootHub
        x: centerX - width / 2
        y: centerY - height / 2
        theme: window.theme
        scale: window.width < 720 ? 0.72 : 1.0
        rootLabel: "/master"
        eyesOpen: window.eyesActive
        statsText: {
            var memories = window.stats.totalMemories || 0;
            var bytes = window.stats.totalBytes || 0;
            var dirs = window.stats.totalDirs || 0;
            return dirs + " dirs · " + formatBytes(bytes) + " · " + memories + " records";
        }
        z: 3
    }

    InspectPanel {
        id: inspectPanel
        x: 20
        y: window.visualBottom - height - 10
        theme: window.theme
        visiblePanel: window.inspectVisible && window.width >= 720 && window.height >= 500
        selectedPath: window.selectedPath ? "/master/memory/" + window.selectedPath : ""
        entryDetail: {
            var dependency = window.selectedPath + ":" + window.treeRevision;
            return memoryModel.selected_detail();
        }
        relativeTimeFn: window.relativeTime
        z: 4
    }

    PressurePanel {
        id: pressurePanel
        x: window.width - width - 20
        y: window.visualBottom - height - 10
        visible: window.width >= 720 && window.height >= 500
        theme: window.theme
        activeCount: window.stats.activeCount || 0
        totalEntries: window.stats.visibleCount || 0
        workingPct: computeWorkingPct()
        episodicPct: computeEpisodicPct()
        coldPct: computeColdPct()
        gcStatus: "idle"
        z: 4
    }

    StatusBar {
        id: statusBar
        anchors.bottom: parent.bottom
        anchors.left: parent.left
        anchors.right: parent.right
        theme: window.theme
        mode: window.filterActive ? "FILTER" : "NORMAL"
        filterActive: window.filterActive
        filterText: window.filterText
        currentPath: window.selectedPath ? "/master/memory/" + window.selectedPath : "/master"
        z: 5
    }
    }

    function formatBytes(bytes) {
        if (!bytes) return "0";
        var K = 1024, M = K * K, G = M * K;
        if (bytes < K) return bytes + "B";
        if (bytes < M) return (bytes / K).toFixed(bytes < 10 * K ? 1 : 0) + "K";
        if (bytes < G) return (bytes / M).toFixed(bytes < 10 * M ? 1 : 0) + "M";
        return (bytes / G).toFixed(bytes < 10 * G ? 1 : 0) + "G";
    }

    function relativeTime(isoString) {
        if (!isoString) return "not available";
        var then = new Date(isoString);
        var difference = Math.max(0, Math.floor((Date.now() - then.getTime()) / 1000));
        if (difference < 60) return difference + "s ago";
        if (difference < 3600) return Math.floor(difference / 60) + "m ago";
        if (difference < 86400) return Math.floor(difference / 3600) + "h ago";
        return Math.floor(difference / 86400) + "d ago";
    }

    function computeWorkingPct() {
        var total = stats.visibleCount || 0;
        return total ? Math.min(100, Math.round((stats.activeCount || 0) / total * 100)) : 0;
    }
    function computeEpisodicPct() { return Math.round((100 - computeWorkingPct()) * 0.6); }
    function computeColdPct() { return Math.max(0, 100 - computeWorkingPct() - computeEpisodicPct()); }

    function keyForCharacter(character) {
        switch (character) {
        case "h": return Qt.Key_H;
        case "j": return Qt.Key_J;
        case "/": return Qt.Key_Slash;
        case "k": return Qt.Key_K;
        case "l": return Qt.Key_L;
        case "d": return Qt.Key_D;
        case "r": return Qt.Key_R;
        case "a": return Qt.Key_A;
        case "e": return Qt.Key_Return;
        }
        return 0;
    }

    function injectHeadlessKeys(sequence) {
        if (!headlessKeyDriver.item) {
            console.error("MMU_HEADLESS real keyboard driver unavailable");
            return;
        }
        headlessKeyDriver.item.inject(sequence);
    }

    function carouselGeometry() {
        var blocks = [];
        for (var i = 0; i < categories.length; i++) {
            var rect = categoryBlockRect(i);
            blocks.push({
                path: categories[i].path,
                name: categories[i].name,
                logicalIndex: i,
                selected: i === selectedRootIndex,
                angle: carouselAngle(i),
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                centerX: rect.x + rect.width / 2,
                centerY: rect.y + rect.height / 2,
                scale: categoryScale(i),
                opacity: categoryOpacity(i)
            });
        }
        return blocks;
    }

    function laneRenderStates() {
        var lanes = [];
        for (var index = 0; index < categories.length; index++) {
            var spoke = spokeRepeater.itemAt(index);
            if (!spoke) continue;
            lanes.push({
                root: categories[index].path,
                active: spoke.activeLane,
                activityLevel: spoke.activityLevel,
                lineOpacity: spoke.lineOpacity,
                lineWidth: spoke.lineWidth,
                glowRadius: spoke.glowRadius,
                startX: spoke.startPos.x,
                startY: spoke.startPos.y,
                endX: spoke.endPos.x,
                endY: spoke.endPos.y
            });
        }
        return lanes;
    }

    function semanticState() {
        var activeRoots = [];
        for (var i = 0; i < categories.length; i++) {
            var spoke = spokeRepeater.itemAt(i);
            if (spoke && spoke.activeLane) activeRoots.push(categories[i].path);
        }
        var detail = memoryModel.selected_detail();
        return {
            selectedPath: selectedPath,
            inspectedPath: inspectPanel.selectedPath,
            selectedExpanded: detail.expanded || false,
            currentContainer: currentContainer,
            selectedRootIndex: selectedRootIndex,
            selectedRootPath: categories.length > 0 ? categories[selectedRootIndex].path : "",
            selectedRootCount: categories.length > 0 ? 1 : 0,
            rootOrder: categories.map(function(category) { return category.path; }),
            rootBlocks: carouselGeometry(),
            selectedAnchor: {
                x: centerX,
                y: centerY + ellipseRadii.height
            },
            folderTransitionActive: categoryTransitionActive,
            visualRootStates: categories.map(function(category) {
                return {
                    path: category.path,
                    entering: category.entering || false,
                    departing: category.departing || false
                };
            }),
            ellipse: {
                centerX: centerX,
                centerY: centerY,
                radiusX: ellipseRadii.width,
                radiusY: ellipseRadii.height
            },
            robotFaceRect: {
                x: robotFaceCenter.x - robotFaceHalfSize.width,
                y: robotFaceCenter.y - robotFaceHalfSize.height,
                width: robotFaceHalfSize.width * 2,
                height: robotFaceHalfSize.height * 2
            },
            carouselAnimating: carouselAnimation.running,
            carouselOffset: carouselOffset,
            pendingNavigationSteps: pendingNavigationSteps,
            carouselFrameStats: lastCarouselFrameStats,
            reconciliationDiagnostics: memoryModel.reconciliation_diagnostics(),
            sceneObjectCounts: {
                roots: categoryRepeater.count,
                spokes: spokeRepeater.count
            },
            activeRoots: activeRoots,
            activeLanes: window.activeRootLanes,
            laneStates: laneRenderStates(),
            keyboardFocusValid: keyHandler.activeFocus || memoryContentDialog.contentHasFocus,
            lastActivityPath: lastActivityPath,
            instructionPath: rootHub.instructionPath,
            instructionKind: rootHub.instructionKind,
            instructionOpacity: rootHub.instructionOpacity,
            instructionGeneration: rootHub.instructionGeneration,
            eyesOpen: rootHub.eyesOpen,
            lastActivityType: lastActivityType,
            animationsEnabled: animationsEnabled,
            viewerOpen: memoryContentDialog.opened,
            viewerLoading: memoryContentDialog.loading,
            viewerFilename: memoryContentDialog.filename,
            viewerContent: memoryContentDialog.rawContent,
            viewerError: memoryContentDialog.errorText,
            viewerFocused: memoryContentDialog.contentHasFocus,
            viewerWidth: memoryContentDialog.width,
            viewerHeight: memoryContentDialog.height,
            viewerMaximumWidth: memoryContentDialog.maximumDialogWidth,
            viewerMaximumHeight: memoryContentDialog.maximumDialogHeight,
            viewerScrollPosition: memoryContentDialog.scrollPosition,
            viewerViewportWidth: memoryContentDialog.viewportWidth,
            viewerViewportHeight: memoryContentDialog.viewportHeight,
            viewerOuterMargin: memoryContentDialog.outerMargin,
            viewerInnerPadding: memoryContentDialog.innerPadding,
            viewerVerticalScrollable: memoryContentDialog.verticalScrollable,
            viewerHorizontalOverflow: memoryContentDialog.horizontalOverflow,
            viewerX: memoryContentDialog.x,
            viewerY: memoryContentDialog.y,
            viewerParentWidth: memoryContentDialog.parent.width,
            viewerParentHeight: memoryContentDialog.parent.height,
            matrixFrameStats: matrixRain.frameStats(),
            width: width,
            height: height
        };
    }

    function revealViewerProbePath(path) {
        var parts = path.split("/");
        var prefix = "";
        for (var i = 0; i + 1 < parts.length; i++) {
            prefix = prefix ? prefix + "/" + parts[i] : parts[i];
            if (!memoryModel.select_node(prefix)) return false;
            if (!memoryModel.selected_detail().expanded)
                memoryModel.toggle_expand(prefix);
        }
        return memoryModel.select_node(path);
    }

    Timer {
        id: headlessStart
        interval: 60
        repeat: false
        onTriggered: {
            if (viewerProbeEnabled) {
                if (revealViewerProbePath(viewerProbePath)) {
                    memoryContentDialog.openLoading(viewerProbePath);
                    memoryModel.request_selected_content();
                } else {
                    memoryContentDialog.showError(viewerProbePath,
                                                  "Viewer probe path not found");
                }
            }
            injectHeadlessKeys(headlessKeys);
            headlessCapture.interval = headlessWaitMs;
            headlessCapture.start();
        }
    }

    Timer {
        id: headlessCapture
        repeat: false
        onTriggered: {
            if (!screenshotPath) {
                console.log("MMU_HEADLESS " + JSON.stringify(semanticState()));
                Qt.quit();
                return;
            }
            var captureTarget = viewerProbeEnabled
                ? memoryContentDialog.contentItem
                : scene;
            captureTarget.grabToImage(function(result) {
                var saved = result.saveToFile(screenshotPath);
                var state = semanticState();
                state.screenshotSaved = saved;
                console.log("MMU_HEADLESS " + JSON.stringify(state));
                Qt.quit();
            });
        }
    }
}
