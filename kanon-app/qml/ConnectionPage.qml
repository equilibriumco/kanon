// Which chain and aggregator the dashboard reads. One at a time.
import QtQuick
import QtQuick.Layouts

import Logos.Theme
import Logos.Controls

Item {
    id: page
    required property var dashboard

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.spacing.xxlarge
        spacing: Theme.spacing.xlarge

        PageHeader {
            Layout.fillWidth: true
            title: qsTr("Connection")
            onBack: page.dashboard.back()
        }

        ColumnLayout {
            Layout.maximumWidth: 640
            spacing: Theme.spacing.large

            LogosText { text: qsTr("Sequencer URL"); font.pixelSize: Theme.typography.secondaryText; color: Theme.palette.textSecondary }
            LogosTextField {
                id: sequencerField
                objectName: "sequencerField"
                Layout.fillWidth: true
                text: page.dashboard.sequencer
            }
            LogosText {
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                font.pixelSize: Theme.typography.secondaryText
                color: Theme.palette.textTertiary
                text: qsTr("HTTPS, or plain HTTP to this machine only. A price read over an interceptable connection could be anyone's.")
            }

            LogosText { text: qsTr("Aggregator program id"); font.pixelSize: Theme.typography.secondaryText; color: Theme.palette.textSecondary }
            LogosTextField {
                id: programField
                objectName: "programField"
                Layout.fillWidth: true
                text: page.dashboard.program
            }
            LogosText {
                Layout.fillWidth: true
                font.pixelSize: Theme.typography.secondaryText
                color: Theme.palette.textTertiary
                text: qsTr("64 hex digits. Every feed and price account is derived from it.")
            }

            LogosText { text: qsTr("Feeds"); font.pixelSize: Theme.typography.secondaryText; color: Theme.palette.textSecondary }
            LogosTextField {
                id: feedsField
                objectName: "feedsField"
                Layout.fillWidth: true
                text: page.dashboard.feeds
            }
            LogosText {
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                font.pixelSize: Theme.typography.secondaryText
                color: Theme.palette.textTertiary
                text: qsTr("The feed ids to read, separated by commas, each in USD unless written ID/QUOTE. The chain cannot list its registrations, so a feed registered on this program is shown once it is named here. Left empty, the five testnet feeds.")
            }

            RowLayout {
                spacing: Theme.spacing.medium
                LogosButton {
                    objectName: "saveButton"
                    text: qsTr("Save and read")
                    variant: LogosButton.Variant.Primary
                    onClicked: {
                        page.dashboard.reconnect(sequencerField.text, programField.text, feedsField.text);
                        page.dashboard.back();
                    }
                }
                LogosButton {
                    text: qsTr("Cancel")
                    onClicked: page.dashboard.back()
                }
            }
        }

        Item { Layout.fillHeight: true }
    }
}
