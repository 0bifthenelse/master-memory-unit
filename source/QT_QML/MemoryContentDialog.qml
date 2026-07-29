import QtQuick 6.0
import QtQuick.Controls 6.0
import QtQuick.Layouts 6.0

/// Modal Markdown viewer for the selected memory file
Dialog {
    id: root
    objectName: "memoryContentDialog"

    required property var hostWindow
    property var theme: null
    property string filename: ""
    property string rawContent: ""
    property string renderedHtml: ""
    property string errorText: ""
    property bool loading: false
    property bool awaitingResult: false

    function screenAvailableGeometry() {
        var screen = hostWindow ? hostWindow.screen : null;
        if (!screen) return Qt.rect(0, 0, 640, 480);
        if (screen.availableGeometry !== undefined)
            return screen.availableGeometry;
        return Qt.rect(screen.virtualX || 0,
                       screen.virtualY || 0,
                       screen.desktopAvailableWidth || screen.width || 640,
                       screen.desktopAvailableHeight || screen.height || 480);
    }

    readonly property rect availableGeometry: screenAvailableGeometry()
    readonly property real hostViewportWidth: hostWindow && hostWindow.width > 0
        ? hostWindow.width
        : availableGeometry.width
    readonly property real hostViewportHeight: hostWindow && hostWindow.height > 0
        ? hostWindow.height
        : availableGeometry.height
    readonly property real viewportWidth: Math.max(1, Math.min(
        parent ? parent.width : hostViewportWidth,
        hostViewportWidth,
        availableGeometry.width))
    readonly property real viewportHeight: Math.max(1, Math.min(
        parent ? parent.height : hostViewportHeight,
        hostViewportHeight,
        availableGeometry.height))
    readonly property real outerMargin: Math.min(24, Math.max(8, viewportWidth * 0.025))
    readonly property real maximumDialogWidth: Math.max(
        1, Math.floor(Math.min(viewportWidth * 0.5, viewportWidth - outerMargin * 2)))
    readonly property real maximumDialogHeight: Math.max(
        1, Math.floor(Math.min(viewportHeight * 0.5, viewportHeight - outerMargin * 2)))
    readonly property real minimumDialogWidth: Math.min(300, maximumDialogWidth)
    readonly property real minimumDialogHeight: Math.min(180, maximumDialogHeight)
    readonly property real innerPadding: Math.min(18, Math.max(10, maximumDialogWidth * 0.05))
    readonly property real lineStep: Math.max(14, contentFont.height * 1.2)
    readonly property bool contentHasFocus: contentArea.activeFocus
    readonly property real scrollPosition: contentScroll.contentItem
        ? contentScroll.contentItem.contentY
        : 0
    readonly property real maximumScrollPosition: contentScroll.contentItem
        ? Math.max(contentScroll.contentItem.originY,
                   contentScroll.contentItem.originY
                       + contentScroll.contentItem.contentHeight
                       - contentScroll.contentItem.height)
        : 0
    readonly property bool verticalScrollable: maximumScrollPosition > 0.5
    readonly property bool horizontalOverflow: contentArea.contentWidth
        > contentScroll.availableWidth + 0.5

    function displayText() {
        if (loading) return "Loading…";
        return errorText || rawContent;
    }


    function measuredLineCount() {
        if (!displayText()) return 1;
        return displayText().split("\n").length;
    }

    function measuredColumnCount() {
        var lines = displayText().split("\n");
        var longest = Math.max(filename.length + 28, 32);
        for (var i = 0; i < lines.length; i++)
            longest = Math.max(longest, lines[i].replace(/\t/g, "    ").length);
        return longest;
    }

    function openLoading(selectedPath) {
        var parts = selectedPath.split("/");
        filename = parts.length ? parts[parts.length - 1] : selectedPath;
        rawContent = "";
        renderedHtml = "";
        errorText = "";
        loading = true;
        awaitingResult = true;
        open();
    }

    function showResult(result) {
        if (!awaitingResult) return;
        awaitingResult = false;
        filename = result.filename || filename;
        rawContent = result.ok ? (result.content || "") : "";
        renderedHtml = result.ok ? (result.html || "") : "";
        errorText = result.ok ? "" : (result.error || "Unable to read memory file");
        loading = false;
        if (!opened) return;
        Qt.callLater(function() { contentArea.forceActiveFocus(); });
    }

    function showError(selectedPath, message) {
        openLoading(selectedPath);
        errorText = message;
        loading = false;
        awaitingResult = false;
        Qt.callLater(function() { contentArea.forceActiveFocus(); });
    }

    function setScrollPosition(value) {
        var flickable = contentScroll.contentItem;
        if (!flickable) return;
        var minimum = flickable.originY;
        var maximum = Math.max(minimum,
                               minimum + flickable.contentHeight - flickable.height);
        flickable.contentY = Math.max(minimum, Math.min(maximum, value));
    }

    function scrollBy(delta) {
        setScrollPosition(scrollPosition + delta);
    }

    function scrollToBeginning() {
        setScrollPosition(contentScroll.contentItem ? contentScroll.contentItem.originY : 0);
    }

    function scrollToEnd() {
        setScrollPosition(maximumScrollPosition);
    }

    parent: Overlay.overlay
    modal: true
    focus: true
    closePolicy: Popup.NoAutoClose
    padding: innerPadding
    dim: true

    width: Math.min(maximumDialogWidth,
                    Math.max(minimumDialogWidth,
                             measuredColumnCount() * contentFont.averageCharacterWidth + innerPadding * 2))
    height: Math.min(maximumDialogHeight,
                     Math.max(minimumDialogHeight,
                              measuredLineCount() * lineStep + innerPadding * 2 + 66))
    x: Math.round((parent.width - width) / 2)
    y: Math.round((parent.height - height) / 2)

    onOpened: Qt.callLater(function() { contentArea.forceActiveFocus(); })
    onClosed: {
        loading = false;
        awaitingResult = false;
        if (keyReturnTarget) keyReturnTarget.forceActiveFocus();
    }

    property Item keyReturnTarget: hostWindow ? hostWindow.contentItem : null

    Overlay.modal: Rectangle {
        color: "#000000"
        opacity: 0.78
    }

    background: Rectangle {
        color: root.theme ? root.theme.bgDeep : "#000000"
        border.color: root.theme ? root.theme.accentOrange : "#FF7D27"
        border.width: root.contentHasFocus ? 2 : 1
    }

    FontMetrics {
        id: contentFont
        font.family: root.theme ? root.theme.fontMono : "monospace"
        font.pixelSize: 11
    }

    contentItem: ColumnLayout {
        spacing: 12

        RowLayout {
            Layout.fillWidth: true
            spacing: 12

            Text {
                text: root.filename || "MEMORY"
                Layout.fillWidth: true
                elide: Text.ElideMiddle
                Layout.alignment: Qt.AlignVCenter
                font.family: root.theme ? root.theme.fontMono : "monospace"
                font.pixelSize: 11
                font.weight: Font.DemiBold
                color: root.theme ? root.theme.accentOrange : "#FF7D27"
            }

            Text {
                text: "j/k scroll • Esc close"
                font.family: root.theme ? root.theme.fontMono : "monospace"
                font.pixelSize: 9
                color: root.theme ? root.theme.accentOrange : "#FF7D27"
                opacity: 0.48
                Layout.alignment: Qt.AlignVCenter
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 1
            color: root.theme ? root.theme.accentOrange : "#FF7D27"
            opacity: 0.30
        }

        ScrollView {
            id: contentScroll
            objectName: "memoryContentScroll"
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true

            function disablePointerScrolling() {
                if (contentItem && contentItem.interactive !== undefined)
                    contentItem.interactive = false;
            }

            Component.onCompleted: disablePointerScrolling()
            onContentItemChanged: disablePointerScrolling()

            ScrollBar.vertical: ScrollBar {
                id: verticalBar
                objectName: "memoryContentVerticalScrollBar"
                policy: ScrollBar.AsNeeded
                interactive: false
                width: 8
                padding: 1
                background: Rectangle {
                    color: "#000000"
                    border.color: root.theme ? root.theme.accentOrange : "#FF7D27"
                    border.width: 1
                    opacity: 0.36
                }
                contentItem: Rectangle {
                    implicitWidth: 6
                    radius: 0
                    color: root.theme ? root.theme.accentOrange : "#FF7D27"
                    opacity: verticalBar.pressed ? 0.95 : 0.68
                }
            }

            ScrollBar.horizontal: ScrollBar {
                id: horizontalBar
                objectName: "memoryContentHorizontalScrollBar"
                policy: ScrollBar.AlwaysOff
                interactive: false
            }

            TextArea {
                id: contentArea
                objectName: "memoryContentText"
                text: (root.loading || root.errorText.length > 0)
                    ? root.displayText()
                    : (root.renderedHtml.length > 0 ? root.renderedHtml : root.rawContent)
                textFormat: (root.loading || root.errorText.length > 0)
                    ? TextEdit.PlainText
                    : (root.renderedHtml.length > 0 ? TextEdit.RichText : TextEdit.MarkdownText)
                readOnly: true
                selectByMouse: false
                activeFocusOnPress: false
                hoverEnabled: false
                wrapMode: TextEdit.WrapAtWordBoundaryOrAnywhere
                color: root.theme ? root.theme.textPrimary : "#FF7D27"
                selectionColor: root.theme ? root.theme.accentOrange : "#FF7D27"
                selectedTextColor: "#000000"
                font.family: root.theme ? root.theme.fontMono : "monospace"
                font.pixelSize: 12
                background: Rectangle { color: "#000000" }
                leftPadding: 6
                rightPadding: 14
                topPadding: 8
                bottomPadding: 8

                Keys.onPressed: function(event) {
                    var handled = true;
                    if (event.key === Qt.Key_J) {
                        root.scrollBy(root.lineStep);
                    } else if (event.key === Qt.Key_K) {
                        root.scrollBy(-root.lineStep);
                    } else if (event.key === Qt.Key_PageDown) {
                        root.scrollBy(contentScroll.availableHeight * 0.9);
                    } else if (event.key === Qt.Key_PageUp) {
                        root.scrollBy(-contentScroll.availableHeight * 0.9);
                    } else if (event.key === Qt.Key_G
                               && (event.modifiers & Qt.ShiftModifier)) {
                        root.scrollToEnd();
                    } else if (event.key === Qt.Key_G) {
                        root.scrollToBeginning();
                    } else if (event.key === Qt.Key_Escape) {
                        root.close();
                    } else {
                        handled = false;
                    }
                    if (handled) event.accepted = true;
                }
            }
        }
    }
}
