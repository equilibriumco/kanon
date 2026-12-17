// The Kanon feed dashboard (U2): what the chain holds for each F7 feed, and a
// pull-mode dry run. QML only: every read is kanon_relayer's, through the host's
// `logos` bridge, because a view has no network of its own.
import QtQuick
import QtQuick.Controls
import QtCore

import Logos.Theme
import Logos.Controls

import "Feeds.js" as Feeds

Rectangle {
    id: root
    color: Theme.palette.background
    implicitWidth: 1280
    implicitHeight: 800

    // One chain at a time, remembered between sessions.
    Settings {
        id: connection
        category: "KanonDashboard"
        property string sequencer: Feeds.DEFAULT_SEQUENCER
        property string program: Feeds.DEFAULT_PROGRAM
        property string gateway: Feeds.DEFAULT_GATEWAY
        property string dataService: Feeds.DEFAULT_DATA_SERVICE
        property string feeds: Feeds.DEFAULT_FEEDS
    }
    property alias sequencer: connection.sequencer
    property alias program: connection.program
    property alias gateway: connection.gateway
    property alias dataService: connection.dataService
    property alias feeds: connection.feeds
    // The feeds read each round, from Connection's list.
    readonly property var feedList: Feeds.parseFeeds(feeds)

    // The latest FeedStatus per feed, and the round that produced them. A round
    // replaces them whole, so a row never mixes two reads.
    property var statuses: notRead(feedList)
    property double refreshedAt: 0
    // Which round is current. An answer from an earlier one (a round still in
    // flight when the connection changed) is dropped, not shown.
    property int generation: 0
    property bool reading: false
    property double now: Date.now()

    readonly property var summary: Feeds.summary(statuses)

    function notRead(list) {
        return list.map(function (f) { return Feeds.quoted(Feeds.unavailable(f.feed, "not read yet"), f.quote); });
    }

    function statusOf(feed) {
        for (var i = 0; i < statuses.length; i++)
            if (statuses[i].feed === feed)
                return statuses[i];
        return Feeds.unavailable(feed, "not read yet");
    }

    // Calls a kanon_relayer method and hands `done` the parsed answer. No host
    // (a bare `qml` preview) reads as a failed call, not as a crash.
    function call(method, args, done) {
        if (typeof logos === "undefined" || !logos) {
            done({ callError: "no Logos host: the dashboard reads through kanon_relayer, which only a Logos host provides" });
            return;
        }
        logos.callModuleAsync("kanon_relayer", method, args, function (text) {
            done(Feeds.answer(text));
        }, 30000);
    }

    // One round: every feed read once. A round still in flight is not doubled
    // unless `restart`, which abandons it.
    //
    // `reading` cannot stick, because every call answers: `callModuleAsync` fires
    // its callback with a timeout error when no reply arrives within `timeoutMs`
    // (30 s, passed in `call` above), and its contract is that the callback fires
    // even when the module never appears (LogosQmlBridge.cpp in logos-view-module).
    // So a round ends within 30 s whatever the module does, and a failed read
    // arrives as `callError` and is shown as unavailable.
    function refresh(restart) {
        if (reading && !restart)
            return;
        generation += 1;
        var mine = generation;
        var list = feedList;
        var round = new Array(list.length);
        var left = list.length;
        reading = true;
        list.forEach(function (f, i) {
            call("feed_status", [sequencer, program, f.feed], function (status) {
                if (mine !== generation)
                    return;
                round[i] = Feeds.quoted(status.callError ? Feeds.unavailable(f.feed, status.callError) : status, f.quote);
                left -= 1;
                if (left === 0) {
                    statuses = round;
                    refreshedAt = Date.now();
                    reading = false;
                }
            });
        });
    }

    function reconnect(newSequencer, newProgram, newFeeds) {
        sequencer = newSequencer.trim();
        program = newProgram.trim();
        feeds = Feeds.formatFeeds(Feeds.parseFeeds(newFeeds));
        statuses = notRead(feedList);
        refreshedAt = 0;
        refresh(true);
    }

    // Every 10 s, one RedStone round.
    Timer {
        interval: 10000
        running: true
        repeat: true
        triggeredOnStart: true
        onTriggered: root.refresh()
    }
    Timer {
        interval: 1000
        running: true
        repeat: true
        onTriggered: root.now = Date.now()
    }

    LogosStackView {
        id: stack
        anchors.fill: parent
        initialItem: FeedsPage { dashboard: root }
        // Page changes are immediate. A slide adds nothing to a dashboard, and
        // a transition that never runs (an offscreen host) left the old page
        // showing over the new one.
        pushEnter: Transition {}
        pushExit: Transition {}
        popEnter: Transition {}
        popExit: Transition {}
        replaceEnter: Transition {}
        replaceExit: Transition {}
    }

    function showFeed(feed) {
        stack.push(Qt.resolvedUrl("FeedDetailPage.qml"), { dashboard: root, feed: feed });
    }
    function showDryRun(feed) {
        stack.push(Qt.resolvedUrl("DryRunPage.qml"), { dashboard: root, feed: feed || feedList[0].feed });
    }
    function showConnection() {
        stack.push(Qt.resolvedUrl("ConnectionPage.qml"), { dashboard: root });
    }
    function back() {
        if (stack.depth > 1)
            stack.pop();
    }
}
