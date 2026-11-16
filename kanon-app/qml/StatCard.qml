// A labelled figure with a caption, as LogosStatCard draws one.
//
// Our own because Basecamp 0.3.0's design system predates LogosStatCard, and
// Basecamp resolves every Logos.* import from its own copy, so a view using it
// fails to compile there ("LogosStatCard is not a type") while loading fine in
// the builder's standalone app. `severity` colours the value, and is an enum as
// LogosStatCard's is: a misspelt `StatCard.Sucess` is undefined, and assigning
// undefined to an int logs "Unable to assign", which the load tests fail on.
import QtQuick
import QtQuick.Layouts

import Logos.Theme
import Logos.Controls

Rectangle {
    id: card
    property string label: ""
    property string value: ""
    property string caption: ""
    enum Severity { None, Success, Warning, Error }
    property int severity: StatCard.None

    implicitHeight: Math.max(108, column.implicitHeight + 2 * Theme.spacing.large)
    implicitWidth: column.implicitWidth + 2 * Theme.spacing.large
    radius: Theme.spacing.radiusLarge
    color: Theme.palette.surfaceRaised

    ColumnLayout {
        id: column
        anchors.fill: parent
        anchors.margins: Theme.spacing.large
        spacing: Theme.spacing.small

        LogosText {
            Layout.fillWidth: true
            text: card.label
            font.pixelSize: Theme.typography.secondaryText
            color: Theme.palette.textSecondary
            elide: Text.ElideRight
        }
        LogosText {
            Layout.fillWidth: true
            text: card.value
            font.pixelSize: Theme.typography.panelTitleText
            font.weight: Theme.typography.weightBold
            elide: Text.ElideRight
            color: card.severity === StatCard.Success ? Theme.palette.success
                 : card.severity === StatCard.Warning ? Theme.palette.warning
                 : card.severity === StatCard.Error ? Theme.palette.error
                 : Theme.palette.text
        }
        LogosText {
            Layout.fillWidth: true
            text: card.caption
            font.pixelSize: Theme.typography.secondaryText
            color: Theme.palette.textSecondary
            elide: Text.ElideRight
        }
        Item { Layout.fillHeight: true }
    }
}
