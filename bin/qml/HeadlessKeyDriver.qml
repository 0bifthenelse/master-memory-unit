import QtQuick 6.0
import QtTest 1.3

/// Loaded only by the application's headless mode. TestCase stays disabled so
/// it never owns the application lifecycle; keyClick still delivers QKeyEvent
/// instances to the production item's active Keys handler.
TestCase {
    name: "MemoryHeadlessKeyDriver"
    when: false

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

    function inject(sequence) {
        for (var index = 0; index < sequence.length; index++) {
            var character = sequence.charAt(index);
            var key = keyForCharacter(character);
            if (key)
                keyClick(key, Qt.NoModifier, 1);
            else
                keyClicks(character);
        }
    }
}
