// Added to the end of tar1090's config.js, on Windows and on Linux.
DefaultCenterLat = -27.0;
DefaultCenterLon = 134.0;
DefaultZoomLvl = 5;
MapType_tar1090 = "osm";
// tar1090 creates every background map visible and hides all but the chosen one once the map exists,
// so satellite imagery could show instead of the street map. Here they start hidden, and tar1090
// then shows the chosen one: OpenStreetMap, or what was last picked in the map's layer menu.
(function () {
    for (const kind of ["Tile", "VectorTile"]) {
        const Layer = ol.layer[kind];
        ol.layer[kind] = class extends Layer {
            constructor(options) {
                const base = options && options.type === "base";
                super(base ? Object.assign({}, options, { visible: false }) : options);
            }
        };
    }
})();
// A banner over the map when the dongle is missing (/api/config says so, with what to do):
// the map then shows no aircraft because nothing receives, not because something is broken.
(function () {
    function show(text) {
        let b = document.getElementById("feeder-banner");
        if (!text) {
            if (b) b.remove();
            return;
        }
        if (!b) {
            b = document.createElement("div");
            b.id = "feeder-banner";
            b.setAttribute("role", "status");
            b.style.cssText = "position:fixed;left:12px;bottom:12px;z-index:9999;max-width:36em;padding:10px 14px;"
                + "background:#fff3cd;color:#222;border:2px solid #b8860b;border-radius:6px;"
                + "font:14px/1.4 sans-serif;box-shadow:0 2px 6px rgba(0,0,0,.25)";
            document.body.appendChild(b);
        }
        b.textContent = text + " ";
        // Aircraft, ships and drones from oceania.watch's other feeders, dongle or not.
        var a = document.createElement("a");
        a.href = "/network/";
        a.textContent = "Network map";
        b.appendChild(a);
    }
    function check() {
        fetch("/api/config", { cache: "no-store" })
            .then(function (r) { return r.ok ? r.json() : null; })
            .then(function (c) {
                show(c && c.dongle === "missing"
                    ? "No dongle. " + (c.dongle_help || "")
                    : null);
            })
            .catch(function () { show(null); });
    }
    window.addEventListener("load", function () {
        check();
        setInterval(check, 10000);
    });
})();
