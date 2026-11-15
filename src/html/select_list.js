(function (root, factory) {
  if (typeof module !== "undefined" && module.exports) {
    module.exports = factory();
  } else {
    root.SelectList = factory();
  }
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
    class SelectList {
        constructor(container) {
            this.container = container;
            this.items = [];
        }
    }
});

