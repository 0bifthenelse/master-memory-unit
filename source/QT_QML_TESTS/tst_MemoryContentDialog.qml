import QtQuick 6.0
import QtQuick.Controls 6.0
import QtTest 1.3
import "../QT_QML"

TestCase {
    id: testCase
    name: "MemoryContentDialog"
    when: windowShown

    property var dialog: null
    property int backgroundNavigationCount: 0

    Item {
        id: host
        width: 800
        height: 600
        focus: true

        Keys.onPressed: function(event) {
            if (event.key === Qt.Key_J || event.key === Qt.Key_K)
                testCase.backgroundNavigationCount++;
            event.accepted = true;
        }
    }

    Component {
        id: dialogComponent
        MemoryContentDialog {
            hostWindow: host.Window.window
            keyReturnTarget: host
        }
    }

    function longContent() {
        var lines = [];
        for (var i = 0; i < 240; i++)
            lines.push(("000" + i).slice(-3) + "  exact content");
        return lines.join("\n") + "\n";
    }

    function denseContent() {
        var sections = [];
        for (var i = 0; i < 48; i++) {
            sections.push("## Section " + i
                          + "\n\n### Subtitle\n\nParagraph with `inline code` and a long path: "
                          + "/projects/master_memory_unit/qt_gui/"
                          + "THIS_IS_A_LONG_UNBROKEN_PATH_SEGMENT_"
                          + "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
                          + "\n\n- first item\n  - nested item\n\n```text\ncode block "
                          + i + "\n```");
        }
        return "# Architecture\n\n" + sections.join("\n\n");
    }

    function resizeViewport(width, height) {
        var viewport = host.Window.window;
        verify(viewport !== null);
        viewport.width = width;
        viewport.height = height;
        host.width = width;
        host.height = height;
        tryCompare(viewport, "width", width);
        tryCompare(viewport, "height", height);
    }

    function openContent(content) {
        dialog.openLoading("records/MEMORY_EXACT");
        dialog.showResult({
            ok: true,
            filename: "MEMORY_EXACT",
            content: content,
            error: ""
        });
        tryVerify(function() { return dialog.opened; });
        tryVerify(function() { return dialog.contentHasFocus; });
    }

    function init() {
        backgroundNavigationCount = 0;
        dialog = createTemporaryObject(dialogComponent, host);
        verify(dialog !== null);
        host.forceActiveFocus();
    }

    function cleanup() {
        if (dialog) {
            dialog.close();
            dialog.destroy();
            dialog = null;
        }
        resizeViewport(800, 600);
    }

    function test_open_focus_preserves_source_and_renders_markdown() {
        var exact = "# Heading\n\nBody text.\n\n**bold** and \u0060code\u0060\n\n- list item\n\n[docs](https://example.invalid/docs)";
        openContent(exact);
        compare(dialog.filename, "MEMORY_EXACT");
        compare(dialog.rawContent, exact);
        compare(dialog.errorText, "");
        verify(dialog.contentHasFocus);

        var contentArea = findChild(dialog, "memoryContentText");
        verify(contentArea !== null);
        compare(contentArea.textFormat, TextEdit.MarkdownText);

        var rendered = contentArea.getText(0, contentArea.length);
        verify(rendered.indexOf("Heading") >= 0);
        verify(rendered.indexOf("Body text.") >= 0);
        verify(rendered.indexOf("bold") >= 0);
        verify(rendered.indexOf("code") >= 0);
        verify(rendered.indexOf("list item") >= 0);
        verify(rendered.indexOf("docs") >= 0);
        verify(rendered.indexOf("# Heading") < 0);
        verify(rendered.indexOf("**bold**") < 0);
        verify(rendered.indexOf("\u0060code\u0060") < 0);

        var headingOffset = rendered.indexOf("Heading");
        var bodyOffset = rendered.indexOf("Body text.");
        verify(headingOffset >= 0);
        verify(bodyOffset >= 0);
        var headingRect = contentArea.positionToRectangle(headingOffset);
        var bodyRect = contentArea.positionToRectangle(bodyOffset);
        verify(headingRect.height > bodyRect.height);
        verify(bodyRect.y > headingRect.y);
    }

    function test_scroll_keys_and_escape_use_real_events() {
        openContent(longContent());
        tryVerify(function() { return dialog.maximumScrollPosition > 0; });

        dialog.scrollToBeginning();
        keyClick(Qt.Key_J);
        verify(dialog.scrollPosition > 0);
        var afterJ = dialog.scrollPosition;

        keyClick(Qt.Key_J);
        verify(dialog.scrollPosition > afterJ);
        keyClick(Qt.Key_K);
        fuzzyCompare(dialog.scrollPosition, afterJ, 1.5);

        dialog.scrollToBeginning();
        keyClick(Qt.Key_PageDown);
        verify(dialog.scrollPosition > dialog.lineStep);
        keyClick(Qt.Key_PageUp);
        fuzzyCompare(dialog.scrollPosition, 0, 1.5);

        keyClick(Qt.Key_G, Qt.ShiftModifier);
        fuzzyCompare(dialog.scrollPosition, dialog.maximumScrollPosition, 1.5);
        keyClick(Qt.Key_G);
        fuzzyCompare(dialog.scrollPosition, 0, 1.5);

        keyClick(Qt.Key_Escape);
        tryVerify(function() { return !dialog.opened; });
    }

    function test_escape_cancels_late_async_result() {
        dialog.openLoading("records/SLOW");
        tryVerify(function() { return dialog.contentHasFocus; });
        keyClick(Qt.Key_Escape);
        tryVerify(function() { return !dialog.opened; });
        dialog.showResult({
            ok: true,
            filename: "SLOW",
            content: "late",
            error: ""
        });
        compare(dialog.opened, false);
        compare(dialog.rawContent, "");
    }

    function test_modal_consumes_navigation_before_background() {
        openContent(longContent());
        keyClick(Qt.Key_J);
        keyClick(Qt.Key_K);
        compare(backgroundNavigationCount, 0);
    }

    function test_malformed_file_error_is_in_theme_and_safe() {
        dialog.showError("records/BROKEN", "Memory *literal* error");
        tryVerify(function() { return dialog.opened; });
        compare(dialog.filename, "BROKEN");
        compare(dialog.rawContent, "");
        compare(dialog.errorText, "Memory *literal* error");
        tryVerify(function() { return dialog.contentHasFocus; });

        var contentArea = findChild(dialog, "memoryContentText");
        verify(contentArea !== null);
        compare(contentArea.textFormat, TextEdit.PlainText);
        compare(contentArea.getText(0, contentArea.length),
                "Memory *literal* error");
    }

    function test_viewport_matrix_wraps_scrolls_and_stays_bounded() {
        var sizes = [
            [520, 360],
            [800, 600],
            [1000, 650],
            [1280, 720],
            [1600, 900],
            [1920, 1080]
        ];

        for (var i = 0; i < sizes.length; i++) {
            resizeViewport(sizes[i][0], sizes[i][1]);
            openContent(denseContent());
            tryVerify(function() { return dialog.verticalScrollable; });

            verify(dialog.width <= Math.floor(dialog.viewportWidth * 0.5));
            verify(dialog.height <= Math.floor(dialog.viewportHeight * 0.5));
            verify(dialog.width <= dialog.maximumDialogWidth);
            verify(dialog.height <= dialog.maximumDialogHeight);
            fuzzyCompare(dialog.x, Math.round((dialog.parent.width - dialog.width) / 2), 1);
            fuzzyCompare(dialog.y, Math.round((dialog.parent.height - dialog.height) / 2), 1);
            verify(dialog.x >= dialog.outerMargin);
            verify(dialog.y >= dialog.outerMargin);
            verify(dialog.x + dialog.width <= dialog.parent.width - dialog.outerMargin);
            verify(dialog.y + dialog.height <= dialog.parent.height - dialog.outerMargin);
            verify(dialog.innerPadding >= 10);
            compare(dialog.contentItem.spacing, 12);
            compare(dialog.horizontalOverflow, false);

            var contentArea = findChild(dialog, "memoryContentText");
            var contentScroll = findChild(dialog, "memoryContentScroll");
            var verticalBar = findChild(dialog, "memoryContentVerticalScrollBar");
            var horizontalBar = findChild(dialog, "memoryContentHorizontalScrollBar");
            verify(contentArea !== null);
            verify(contentScroll !== null);
            verify(verticalBar !== null);
            verify(horizontalBar !== null);
            compare(contentArea.wrapMode, TextEdit.WrapAtWordBoundaryOrAnywhere);
            compare(contentArea.font.pixelSize, 12);
            verify(contentArea.topPadding >= 8);
            compare(contentArea.selectByMouse, false);
            compare(contentArea.activeFocusOnPress, false);
            compare(contentArea.hoverEnabled, false);
            compare(contentScroll.contentItem.interactive, false);
            compare(verticalBar.interactive, false);
            compare(horizontalBar.interactive, false);
            compare(horizontalBar.policy, ScrollBar.AlwaysOff);

            dialog.close();
            tryVerify(function() { return !dialog.opened; });
        }
    }
}
