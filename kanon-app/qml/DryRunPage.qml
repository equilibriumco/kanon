// A pull-mode dry run: fetch the latest signed payload from a gateway and verify
// it as a pull-mode program would, against the feed's registration and the
// chain's clock. Nothing is sent to the chain.
import QtQuick
import QtQuick.Layouts

import Logos.Theme
import Logos.Controls

import "Feeds.js" as Feeds

Item {
    id: page
    required property var dashboard
    property string feed: "BTC"
    // The quote the verified price is read in: the one Connection's list gives
    // the feed, else the one typed after a slash, else USD.
    property string quote: Feeds.DEFAULT_QUOTE

    property bool running: false
    property var result: null     // Feeds.dryRun(...) of the last answer
    property int generation: 0

    function quoteOf(feed) {
        var list = dashboard.feedList;
        for (var i = 0; i < list.length; i++)
            if (list[i].feed === feed)
                return list[i].quote;
        return Feeds.DEFAULT_QUOTE;
    }

    function run() {
        generation += 1;
        var mine = generation;
        running = true;
        result = null;
        // Strict, unlike Connection's list: "," or "/EUR" names no feed, and
        // falling back to the default list dry-ran BTC unasked.
        // @diogofriggo on #145.
        var typed = feedField.text.trim();
        var entries = Feeds.feedEntries(typed);
        if (entries.length === 0) {
            running = false;
            result = { outcome: "unchecked", detail: qsTr("Name a feed id to dry-run, such as BTC.") };
            return;
        }
        var entry = entries[0];
        var chosen = entry.feed;
        quote = typed.indexOf("/") < 0 ? quoteOf(chosen) : entry.quote;
        dashboard.gateway = gatewayField.text.trim();
        dashboard.dataService = serviceField.text.trim();
        dashboard.call("dry_run",
                       [dashboard.sequencer, dashboard.program, chosen, dashboard.gateway, dashboard.dataService],
                       function (answer) {
            if (mine !== generation)
                return;
            running = false;
            result = answer.callError
                     ? { outcome: "unchecked", detail: answer.callError }
                     : Feeds.dryRun(answer);
        });
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.spacing.xxlarge
        spacing: Theme.spacing.xlarge

        PageHeader {
            Layout.fillWidth: true
            overline: qsTr("Pull mode")
            title: qsTr("Dry run")
            onBack: page.dashboard.back()
        }

        LogosText {
            Layout.fillWidth: true
            Layout.maximumWidth: 760
            wrapMode: Text.WordWrap
            color: Theme.palette.textSecondary
            text: qsTr("Fetch the latest signed payload from a RedStone gateway and verify it the way a pull-mode program would, against the feed's registration and the chain's clock. Nothing is sent to the chain. The payload is fetched from the gateway named here, which sees this machine's address, as it would for a pull-mode consumer fetching at read time.")
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.spacing.large

            ColumnLayout {
                LogosText { text: qsTr("Feed"); font.pixelSize: Theme.typography.secondaryText; color: Theme.palette.textSecondary }
                LogosTextField {
                    id: feedField
                    objectName: "feedField"
                    Layout.preferredWidth: 160
                    // Any registered feed id, not only the ones the overview
                    // reads; "ID/QUOTE" names the quote of one it does not.
                    text: page.feed
                }
            }
            ColumnLayout {
                Layout.fillWidth: true
                LogosText { text: qsTr("Gateway"); font.pixelSize: Theme.typography.secondaryText; color: Theme.palette.textSecondary }
                LogosTextField {
                    id: gatewayField
                    objectName: "gatewayField"
                    Layout.fillWidth: true
                    text: page.dashboard.gateway
                }
            }
            ColumnLayout {
                Layout.fillWidth: true
                LogosText { text: qsTr("Data service"); font.pixelSize: Theme.typography.secondaryText; color: Theme.palette.textSecondary }
                LogosTextField {
                    id: serviceField
                    Layout.fillWidth: true
                    text: page.dashboard.dataService
                }
            }
            LogosButton {
                objectName: "runDryRunButton"
                Layout.alignment: Qt.AlignBottom
                text: page.running ? qsTr("Running…") : qsTr("Run dry run")
                variant: LogosButton.Variant.Primary
                enabled: !page.running
                onClicked: page.run()
            }
        }

        // Verified: the price, when it was observed, and how many signed.
        LogosNotice {
            Layout.fillWidth: true
            visible: page.result !== null && page.result.outcome === "verified"
            severity: LogosNotice.Success
            title: qsTr("Would verify")
            message: page.result && page.result.outcome === "verified"
                     ? qsTr("A pull-mode program given this payload now would accept it: %1 %2, observed %3 UTC, %4 authorised signers counted.")
                           .arg(page.result.price).arg(page.quote).arg(page.result.observed).arg(page.result.signers)
                     : ""
        }

        // Refused: the aggregator's own code for the cause.
        LogosNotice {
            Layout.fillWidth: true
            visible: page.result !== null && page.result.outcome === "refused"
            severity: LogosNotice.Error
            title: page.result && page.result.outcome === "refused"
                   ? qsTr("Would be refused · chain code %1 · %2").arg(page.result.code).arg(page.result.cause)
                   : ""
            message: page.result && page.result.outcome === "refused"
                     ? [page.result.detail, page.result.check].filter(function (t) { return t; }).join("\n")
                     : ""
        }

        // Nothing checked: no code, the reason in its place.
        LogosNotice {
            Layout.fillWidth: true
            visible: page.result !== null && page.result.outcome === "unchecked"
            severity: LogosNotice.Warning
            title: qsTr("Could not check")
            message: page.result && page.result.outcome === "unchecked"
                     ? page.result.detail + "\n" + qsTr("A refusal says the payload is wrong; this says nothing was checked.")
                     : ""
        }

        LogosText {
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
            font.pixelSize: Theme.typography.secondaryText
            color: Theme.palette.textTertiary
            text: qsTr("Pull mode counts its signers; the push-mode account does not record them, so this is the only place the quorum behind a price is visible.")
        }

        Item { Layout.fillHeight: true }
    }
}
