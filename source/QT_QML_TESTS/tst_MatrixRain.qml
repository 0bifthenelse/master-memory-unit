import QtQuick 6.0
import QtTest 1.3
import "../QT_QML"

TestCase {
    id: testCase
    name: "MatrixRain"
    when: windowShown

    Item {
        id: host
        width: 800
        height: 600
    }

    Component {
        id: rainComponent
        MatrixRain {
            width: 800
            height: 600
            animationEnabled: false
        }
    }

    property var rain: null

    function init() {
        rain = createTemporaryObject(rainComponent, host);
        verify(rain !== null);
        tryCompare(rain.snapshot(), "length", 7);
    }

    function cleanup() {
        if (rain) {
            rain.destroy();
            rain = null;
        }
    }

    function test_exactly_one_animation_driver() {
        compare(rain.animationDriverCount, 1);
        compare(rain.driverRunning, false);
    }

    function test_delta_time_preserves_original_slow_speed() {
        var initial = rain.snapshot()[0];
        for (var i = 0; i < 60; i++)
            rain.advanceFrame(1 / 60);
        var expected = (initial + 1000 / rain.columns[0].duration) % 1;
        fuzzyCompare(rain.snapshot()[0], expected, 0.00001);
    }

    function test_large_stall_delta_is_clamped() {
        var initial = rain.snapshot()[0];
        rain.advanceFrame(2.0);
        var expected = (initial
                        + rain.maximumDeltaSeconds * 1000 / rain.columns[0].duration) % 1;
        fuzzyCompare(rain.snapshot()[0], expected, 0.00001);
    }

    function test_driver_pauses_while_hidden_or_disabled() {
        rain.animationEnabled = true;
        rain.visible = false;
        tryCompare(rain, "driverRunning", false);
        rain.animationEnabled = false;
        rain.visible = true;
        tryCompare(rain, "driverRunning", false);
    }
}
