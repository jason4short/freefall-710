
(function (root, factory) {
  if (typeof module !== "undefined" && module.exports) {
    module.exports = factory();
  } else {
    root.FreeFallAPI = factory();
  }
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
    class FreeFallAPI {
        constructor(base_uri) {
            this.base_uri = base_uri;
        }

        async _request(path, options) {
            const response = await fetch(`${this.base_uri}${path}`, options);
            if (!response.ok) {
                throw new Error(`HTTP error! status: ${response.status}`);
            }
            return response;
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
        getHistory() { return this._get('/history'); }
        getControl() { return this._get('/control'); }
        getConfig()  { return this._get('/config'); }

        setControl(controlData) { return this._post('/control', controlData); }
        setConfig(configData)   { return this._post('/config', configData); }

        reboot() { return this._request('/reboot', { method: 'POST' }); }
    }

    return FreeFallAPI;
});
