// The overview: the chain's clock, how many feeds are fresh, and one row per feed.
import QtQuick
import QtQuick.Layouts

import Logos.Theme
import Logos.Controls

import "Feeds.js" as Feeds

Item {
    id: page
    required property var dashboard
    readonly property var summary: dashboard.summary
    readonly property var rows: dashboard.statuses.map(Feeds.row)

    // LogosTable reads roles off a model, so the rows go through a ListModel,
    // refilled whole each round.
    ListModel { id: rowModel }
    function fill() {
        rowModel.clear();
        for (var i = 0; i < rows.length; i++)
            rowModel.append(rows[i]);
    }
    onRowsChanged: fill()
    Component.onCompleted: fill()

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.spacing.xxlarge
        spacing: Theme.spacing.xlarge

        PageHeader {
            Layout.fillWidth: true
            backButton: false
            overline: qsTr("Kanon · RedStone on LEZ")
            title: qsTr("Feeds")

            ColumnLayout {
                spacing: 2
                LogosText {
                    text: qsTr("Sequencer")
                    font.pixelSize: Theme.typography.secondaryText
                    color: Theme.palette.textSecondary
                }
                LogosText {
                    text: Feeds.host(page.dashboard.sequencer)
                    font.family: Theme.typography.mono
                    font.pixelSize: Theme.typography.secondaryText
                }
            }
            ColumnLayout {
                spacing: 2
                LogosText {
                    text: qsTr("Aggregator")
                    font.pixelSize: Theme.typography.secondaryText
                    color: Theme.palette.textSecondary
                }
                LogosText {
                    text: Feeds.shortened(page.dashboard.program)
                    font.family: Theme.typography.mono
                    font.pixelSize: Theme.typography.secondaryText
                }
            }
            LogosButton {
                objectName: "connectionButton"
                text: qsTr("Connection")
                onClicked: page.dashboard.showConnection()
            }
        }

        // The chain cannot be read: say so once, with the module's reason, and
        // keep the table below with every value unknown.
        LogosNotice {
            Layout.fillWidth: true
            visible: page.summary.allUnavailable && page.dashboard.refreshedAt > 0
            severity: LogosNotice.Warning
            title: qsTr("The sequencer is not answering")
            message: page.summary.firstError
                     + "\n" + qsTr("Nothing on this screen is a price until the chain answers again.")
            actions: [
                LogosButton {
                    text: qsTr("Try again")
                    onClicked: page.dashboard.refresh(true)
                }
            ]
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.spacing.medium

            StatCard {
                Layout.fillWidth: true
                label: qsTr("Chain clock")
                value: page.summary.clock
                caption: page.summary.clockDate
            }
            StatCard {
                Layout.fillWidth: true
                label: qsTr("Fresh")
                value: page.summary.fresh + " " + qsTr("of %1 feeds").arg(page.summary.total)
                caption: qsTr("Within the registered maxAge")
                severity: page.summary.fresh === page.summary.total ? StatCard.Success : StatCard.None
            }
            StatCard {
                Layout.fillWidth: true
                label: qsTr("Need attention")
                value: String(page.summary.attention)
                caption: qsTr("Stale, unpublished, unregistered or unreadable")
                severity: page.summary.attention > 0 ? StatCard.Warning : StatCard.None
            }
            StatCard {
                Layout.fillWidth: true
                label: qsTr("Refreshed")
                value: page.dashboard.refreshedAt > 0
                       ? Feeds.duration(Math.max(0, page.dashboard.now - page.dashboard.refreshedAt)) + " " + qsTr("ago")
                       : qsTr("reading…")
                caption: qsTr("Every 10 s, one RedStone round")
            }
        }

        LogosTable {
            id: table
            Layout.fillWidth: true
            Layout.fillHeight: true
            model: rowModel
            onRowClicked: function (index, row) { page.dashboard.showFeed(page.rows[index].feed); }
            columns: [
                LogosTableColumn {
                    title: qsTr("Feed"); role: "feed"; minWidth: 120; preferredWidth: 160
                    cellDelegate: Component {
                        ColumnLayout {
                            spacing: 0
                            LogosText {
                                objectName: rowItem ? "feed-" + rowItem.feed : ""
                                text: (rowItem ? rowItem.feed : "")
                                font.weight: Theme.typography.weightBold
                            }
                            LogosText {
                                text: (rowItem ? rowItem.pair : "")
                                font.pixelSize: Theme.typography.secondaryText
                                color: Theme.palette.textSecondary
                            }
                        }
                    }
                },
                LogosTableColumn { title: qsTr("Price (USD)"); role: "price"; minWidth: 160; fillWidth: true },
                LogosTableColumn { title: qsTr("Observed"); role: "observed"; minWidth: 100 },
                LogosTableColumn {
                    title: qsTr("Age / maxAge"); role: "age"; minWidth: 150
                    cellDelegate: Component {
                        ColumnLayout {
                            spacing: Theme.spacing.tiny
                            LogosText { text: (rowItem ? rowItem.age : "") }
                            LogosProgressBar {
                                Layout.preferredWidth: 110
                                value: (rowItem ? rowItem.ageFraction : 0)
                                visible: (rowItem ? rowItem.age : "") !== "—"
                            }
                        }
                    }
                },
                LogosTableColumn { title: qsTr("Quorum"); role: "quorum"; minWidth: 100 },
                LogosTableColumn {
                    title: qsTr("Status"); role: "status"; minWidth: 140
                    cellDelegate: Component {
                        Item {
                            implicitHeight: badge.implicitHeight
                            VerdictBadge {
                                id: badge
                                anchors.verticalCenter: parent.verticalCenter
                                text: (rowItem ? rowItem.status : "")
                                severity: (rowItem ? rowItem.severity : "")
                            }
                        }
                    }
                }
            ]
        }

        RowLayout {
            Layout.fillWidth: true
            LogosText {
                Layout.fillWidth: true
                text: qsTr("Read from the chain; nothing here needs the relayer running or a key.")
                font.pixelSize: Theme.typography.secondaryText
                color: Theme.palette.textSecondary
            }
            LogosButton {
                objectName: "dryRunButton"
                text: qsTr("Pull dry run")
                variant: LogosButton.Variant.Primary
                onClicked: page.dashboard.showDryRun("BTC")
            }
        }
    }
}
