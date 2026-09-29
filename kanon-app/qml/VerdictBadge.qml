// A verdict's badge, coloured by its severity (Feeds.js's `severity`).
import QtQuick

import Logos.Theme
import Logos.Controls

LogosBadge {
    property string severity: "info"

    color: severity === "success" ? Theme.palette.success
         : severity === "warning" ? Theme.palette.warning
         : severity === "error" ? Theme.palette.error
         : Theme.palette.textSecondary
}
