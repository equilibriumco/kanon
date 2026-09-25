// One feed: its price, age and quorum, what a consumer would read now, the
// registration, and the signer set.
import QtQuick
import QtQuick.Layouts

import Logos.Theme
import Logos.Controls

import "Feeds.js" as Feeds

Item {
    id: page
    required property var dashboard
    required property string feed

    readonly property var status: dashboard.statusOf(feed)
    readonly property var row: Feeds.row(status)
    readonly property var meaning: Feeds.verdict(status.verdict)
    readonly property bool hasPrice: typeof status.price === "string"

    LogosScrollView {
        anchors.fill: parent
        contentWidth: availableWidth

        ColumnLayout {
            width: parent.width
            spacing: Theme.spacing.xlarge

            Item { Layout.preferredHeight: Theme.spacing.xlarge }

            PageHeader {
                Layout.fillWidth: true
                Layout.leftMargin: Theme.spacing.xxlarge
                Layout.rightMargin: Theme.spacing.xxlarge
                overline: qsTr("Feeds / %1").arg(page.feed)
                title: page.row.pair
                onBack: page.dashboard.back()

                VerdictBadge {
                    text: page.row.status
                    severity: page.row.severity
                }
                LogosButton {
                    text: qsTr("Dry run this feed")
                    onClicked: page.dashboard.showDryRun(page.feed)
                }
            }

            RowLayout {
                Layout.fillWidth: true
                Layout.leftMargin: Theme.spacing.xxlarge
                Layout.rightMargin: Theme.spacing.xxlarge
                spacing: Theme.spacing.medium

                LogosStatCard {
                    Layout.fillWidth: true
                    label: qsTr("Published price")
                    value: page.row.price
                    caption: page.hasPrice ? qsTr("Q64.64 %1").arg(page.status.price_q64) : qsTr("nothing published")
                }
                LogosStatCard {
                    Layout.fillWidth: true
                    label: qsTr("Age")
                    value: typeof page.status.age_ms === "number" ? Feeds.duration(page.status.age_ms) : "—"
                    caption: typeof page.status.max_age_ms === "number"
                             ? qsTr("of %1 · observed %2 · clock %3 UTC")
                                   .arg(Feeds.duration(page.status.max_age_ms))
                                   .arg(page.row.observed)
                                   .arg(typeof page.status.now_ms === "number" ? Feeds.utcTime(page.status.now_ms) : "—")
                             : ""
                    severity: page.status.verdict === "stale" ? LogosStatCard.Warning : LogosStatCard.None
                }
                LogosStatCard {
                    Layout.fillWidth: true
                    label: qsTr("Quorum")
                    value: page.row.quorum === "—" ? "—" : qsTr("%1 signers").arg(page.row.quorum)
                    caption: qsTr("Enforced by the aggregator when it published")
                }
            }

            LogosNotice {
                Layout.fillWidth: true
                Layout.leftMargin: Theme.spacing.xxlarge
                Layout.rightMargin: Theme.spacing.xxlarge
                severity: page.meaning.severity === "success" ? LogosNotice.Success
                        : page.meaning.severity === "warning" ? LogosNotice.Warning
                        : page.meaning.severity === "error" ? LogosNotice.Error
                        : LogosNotice.Info
                title: page.meaning.sentence
                message: page.status.error ? page.status.error : ""
            }

            RowLayout {
                Layout.fillWidth: true
                Layout.leftMargin: Theme.spacing.xxlarge
                Layout.rightMargin: Theme.spacing.xxlarge
                Layout.bottomMargin: Theme.spacing.xxlarge
                spacing: Theme.spacing.medium
                visible: page.status.registered === true

                LogosGroupBox {
                    Layout.fillWidth: true
                    Layout.preferredWidth: 1
                    Layout.alignment: Qt.AlignTop
                    title: qsTr("Registration")

                    GridLayout {
                        anchors.fill: parent
                        columns: 2
                        columnSpacing: Theme.spacing.large
                        rowSpacing: Theme.spacing.small

                        Repeater {
                            model: [
                                [qsTr("Feed id"), page.feed],
                                [qsTr("Decimals"), String(page.status.decimals)],
                                [qsTr("maxAge"), qsTr("%1 ms").arg(page.status.max_age_ms)],
                                [qsTr("Paused"), page.status.paused ? qsTr("Yes") : qsTr("No")]
                            ]
                            delegate: RowLayout {
                                id: field
                                required property var modelData
                                Layout.columnSpan: 2
                                LogosText {
                                    Layout.preferredWidth: 120
                                    text: field.modelData[0]
                                    color: Theme.palette.textSecondary
                                }
                                LogosText { text: field.modelData[1] }
                            }
                        }
                        LogosText { text: qsTr("Feed account"); color: Theme.palette.textSecondary }
                        LogosCopyableText {
                            objectName: "feedAccount"
                            Layout.fillWidth: true
                            text: page.status.feed_account || ""
                        }
                        LogosText { text: qsTr("Base asset"); color: Theme.palette.textSecondary }
                        LogosCopyableText {
                            Layout.fillWidth: true
                            text: page.status.base_asset || ""
                        }
                        LogosText { text: qsTr("Quote asset"); color: Theme.palette.textSecondary }
                        LogosCopyableText {
                            Layout.fillWidth: true
                            text: page.status.quote_asset || ""
                        }
                    }
                }

                LogosGroupBox {
                    Layout.fillWidth: true
                    Layout.preferredWidth: 1
                    Layout.alignment: Qt.AlignTop
                    title: qsTr("Signer set · any %1 of these %2 must sign")
                               .arg(page.status.threshold).arg((page.status.signers || []).length)

                    ColumnLayout {
                        anchors.fill: parent
                        spacing: Theme.spacing.small
                        Repeater {
                            model: page.status.signers || []
                            delegate: LogosCopyableText {
                                required property string modelData
                                Layout.fillWidth: true
                                text: "0x" + modelData
                            }
                        }
                    }
                }
            }
        }
    }
}
