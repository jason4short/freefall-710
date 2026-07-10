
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

        async getStatus() {
            const response = await fetch(`${this.base_uri}/status`);
            if (!response.ok) {
                throw new Error(`HTTP error! status: ${response.status}`);
            }
            const statusData = response.json();
            return statusData;
        }

        async getHistory() {
            const response = await fetch(`${this.base_uri}/history`);
            if (!response.ok) {
                throw new Error(`HTTP error! status: ${response.status}`);
            }
            const historyData = await response.json().catch(() => {
                throw new Error("Failed to parse history response");
            })
            return historyData;
        }

        async getControl() {
            const response = await fetch(`${this.base_uri}/control`);
            if (!response.ok) {
                throw new Error(`HTTP error! status: ${response.status}`);
            }
            const controlData = response.json();
            return controlData;
        }

        async setControl(controlData) {
            const response = await fetch(`${this.base_uri}/control`, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              body: JSON.stringify(controlData)
            });
            if (!response.ok) {
                throw new Error(`Control update failed: ${response.status}`);
            }
        }

        async getConfig() {
            const response = await fetch(`${this.base_uri}/config`);
            if (!response.ok) {
                throw new Error(`HTTP error! status: ${response.status}`);
            }
            const configData = await response.json();
            return configData;
        }

        async setConfig(configData) {
            const response = await fetch(`${this.base_uri}/config`, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              body: JSON.stringify(configData)
            });
            if (!response.ok) {
                throw new Error(`Config update failed: ${response.status}`);
            }
        }

        async reboot() {
            const response = await fetch(`${this.base_uri}/reboot`, {
              method: 'POST'
            });
            if (!response.ok) {
                throw new Error(`Reboot failed: ${response.status}`);
            }
        }
    }

    return FreeFallAPI;
});