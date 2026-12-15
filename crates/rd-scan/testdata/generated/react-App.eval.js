{__webpack_require__.r(__webpack_exports__);
/* harmony export */ __webpack_require__.d(__webpack_exports__, {
/* harmony export */   couponResult: () => (/* binding */ couponResult),
/* harmony export */   "default": () => (/* binding */ App),
/* harmony export */   total: () => (/* binding */ total)
/* harmony export */ });
/* harmony import */ var react__WEBPACK_IMPORTED_MODULE_0__ = __webpack_require__(/*! react */ "./node_modules/react/index.js");
/* harmony import */ var react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__ = __webpack_require__(/*! react/jsx-dev-runtime */ "./node_modules/react/jsx-dev-runtime.js");


// Loaded on demand (its own webpack chunk), so only the help test runs it.

const Help = /*#__PURE__*/(0,react__WEBPACK_IMPORTED_MODULE_0__.lazy)(() => __webpack_require__.e(/*! import() */ "src_Help_tsx").then(() => (__webpack_require__(/*! ./Help */ "./src/Help.tsx"))));
function couponResult(code) {
  switch (code.trim().toUpperCase()) {
    case 'SAVE10':
      return {
        status: 'ok',
        percent: 10
      };
    case 'OLD5':
      return {
        status: 'expired',
        percent: 0
      };
    default:
      return {
        status: 'unknown',
        percent: 0
      };
  }
}
function total(lines, percent) {
  const sum = lines.reduce((acc, line) => acc + line.price, 0);
  if (percent > 0) {
    return (sum * (100 - percent) / 100).toFixed(2);
  }
  return sum.toFixed(2);
}
function App() {
  const [lines, setLines] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)([]);
  const [percent, setPercent] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)(0);
  const [code, setCode] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)('');
  const [message, setMessage] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)('');
  const [ready, setReady] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)(false);
  const [showHelp, setShowHelp] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)(false);
  (0,react__WEBPACK_IMPORTED_MODULE_0__.useEffect)(() => {
    setReady(true);
  }, []);
  function addItem() {
    setLines(prev => [...prev, {
      name: 'Widget',
      price: 25
    }]);
  }
  function applyCoupon() {
    const result = couponResult(code);
    if (result.status === 'ok') {
      setPercent(result.percent);
      setMessage(`Coupon ${code} applied`);
    } else if (result.status === 'expired') {
      setMessage('Coupon expired');
    } else {
      setMessage('Unknown coupon');
    }
  }
  return /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("main", {
    id: "cart",
    "data-ready": ready ? 'true' : 'false',
    children: [/*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("h1", {
      children: "Shop"
    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("button", {
      id: "add",
      onClick: addItem,
      children: "Add widget"
    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("p", {
      children: ["Items: ", /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("span", {
        id: "count",
        children: lines.length
      }, void 0, false)]
    }, void 0, true), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("p", {
      children: ["Total: $", /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("span", {
        id: "total",
        children: total(lines, percent)
      }, void 0, false)]
    }, void 0, true), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("input", {
      id: "coupon",
      value: code,
      onChange: e => setCode(e.target.value)
    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("button", {
      id: "apply",
      onClick: applyCoupon,
      children: "Apply"
    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("p", {
      id: "message",
      children: message
    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("button", {
      id: "help",
      onClick: () => setShowHelp(true),
      children: "Help"
    }, void 0, false), showHelp && /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(react__WEBPACK_IMPORTED_MODULE_0__.Suspense, {
      fallback: /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)("p", {
        children: "Loading help..."
      }, void 0, false),
      children: /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(Help, {}, void 0, false)
    }, void 0, false)]
  }, void 0, true);
}

//# sourceURL=webpack://react-webpack-probe/./src/App.tsx?
}