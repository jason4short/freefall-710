
(function (root, factory) {
  if (typeof module !== "undefined" && module.exports) {
    module.exports = factory();
  } else {
    root.FreeFallAPI = factory();
  }
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
    class FreeFallAPI {
        constructor(base_uri, requestTimeoutMs = 4000) {
            this.base_uri = base_uri;
            this.requestTimeoutMs = requestTimeoutMs;
        }

        async _request(path, options) {
            // Bound how long a stalled request can hold open one of the
            // device's few HTTP connection slots - an aborted request closes
            // the underlying socket immediately instead of leaving it to
            // linger until the device's own (much longer) socket timeout.
            const controller = new AbortController();
            const timeout = setTimeout(() => controller.abort(), this.requestTimeoutMs);
            try {
                const response = await fetch(`${this.base_uri}${path}`, { ...options, signal: controller.signal });
                if (!response.ok) {
                    const detail = (await response.text().catch(() => "")).trim();
                    throw new Error(detail ? `${detail} (HTTP ${response.status})` : `HTTP error! status: ${response.status}`);
                }
                return response;
            } finally {
                clearTimeout(timeout);
            }
        }

        async _get(path) {
            return (await this._request(path)).json();
        }

        _post(path, body) {
            return this._request(path, {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify(body),
            });
        }

        getStatus()  { return this._get('/status'); }
        getHistory(seconds) { return this._get(seconds != null ? `/history?seconds=${seconds}` : '/history'); }
        getControl() { return this._get('/control'); }
        getConfig()  { return this._get('/config'); }
        getWifiScan() { return this._get('/wifi_scan'); }

        setControl(controlData) { return this._post('/control', controlData); }
        setConfig(configData)   { return this._post('/config', configData); }

        reboot() { return this._request('/reboot', { method: 'POST' }); }
    }

    return FreeFallAPI;
});
