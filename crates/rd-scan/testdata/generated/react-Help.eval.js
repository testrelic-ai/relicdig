{__webpack_require__.r(__webpack_exports__);
/* harmony export */ __webpack_require__.d(__webpack_exports__, {
/* harmony export */   "default": () => (/* binding */ Help)
/* harmony export */ });
/* harmony import */ var react__WEBPACK_IMPORTED_MODULE_0__ = __webpack_require__(/*! react */ "./node_modules/react/index.js");
/* harmony import */ var react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__ = __webpack_require__(/*! react/jsx-dev-runtime */ "./node_modules/react/jsx-dev-runtime.js");


function Help() {
  const [topic, setTopic] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)('coupons');
  function next() {
    if (topic === 'coupons') {
      setTopic('shipping');
    } else {
      setTopic('coupons');
    }
  }
  return /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("section", {
    id: "help-panel",
    children: [/*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("h2", {
      id: "help-title",
      children: ["Help: ", topic]
    }, void 0, true), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("p", {
      children: "SAVE10 takes 10% off. OLD5 has expired."
    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("button", {
      id: "help-next",
      onClick: next,
      children: "Next topic"
    }, void 0, false)]
  }, void 0, true);
}

//# sourceURL=webpack://react-webpack-probe/./src/Help.tsx?
}