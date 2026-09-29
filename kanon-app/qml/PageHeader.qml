// A page's title row: back, an overline and the title, and room on the right.
import QtQuick
import QtQuick.Layouts

import Logos.Theme
import Logos.Controls

RowLayout {
    id: header
    property string overline: ""
    property string title: ""
    property bool backButton: true
    default property alias trailing: trailingRow.data
    signal back()

    spacing: Theme.spacing.large

    LogosButton {
        objectName: "backButton"
        visible: header.backButton
        text: qsTr("Back")
        onClicked: header.back()
    }
    ColumnLayout {
        spacing: 2
        LogosText {
            visible: header.overline !== ""
            text: header.overline
            font.pixelSize: Theme.typography.secondaryText
            color: Theme.palette.textSecondary
        }
        LogosText {
            text: header.title
            font.pixelSize: Theme.typography.titleText
            font.weight: Theme.typography.weightBold
        }
    }
    Item { Layout.fillWidth: true }
    RowLayout {
        id: trailingRow
        spacing: Theme.spacing.medium
    }
}
