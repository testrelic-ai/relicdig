__webpack_require__.r(__webpack_exports__);
/* harmony export */ __webpack_require__.d(__webpack_exports__, {
/* harmony export */   "default": () => (/* binding */ Cart)
/* harmony export */ });
/* harmony import */ var react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__ = __webpack_require__(/*! react/jsx-dev-runtime */ "(app-pages-browser)/./node_modules/next/dist/compiled/react/jsx-dev-runtime.js");
/* harmony import */ var react__WEBPACK_IMPORTED_MODULE_1__ = __webpack_require__(/*! react */ "(app-pages-browser)/./node_modules/next/dist/compiled/react/index.js");
/* harmony import */ var react__WEBPACK_IMPORTED_MODULE_1___default = /*#__PURE__*/__webpack_require__.n(react__WEBPACK_IMPORTED_MODULE_1__);
/* harmony import */ var _Help__WEBPACK_IMPORTED_MODULE_2__ = __webpack_require__(/*! ./Help */ "(app-pages-browser)/./app/Help.tsx");
/* __next_internal_client_entry_do_not_use__ default auto */ 
var _s = $RefreshSig$();


const ITEM_PRICE = 25;
function formatMoney(amount) {
    return `$${amount.toFixed(2)}`;
}
function Cart() {
    _s();
    const [items, setItems] = (0,react__WEBPACK_IMPORTED_MODULE_1__.useState)([]);
    const [discount, setDiscount] = (0,react__WEBPACK_IMPORTED_MODULE_1__.useState)(0);
    const [code, setCode] = (0,react__WEBPACK_IMPORTED_MODULE_1__.useState)('');
    const [message, setMessage] = (0,react__WEBPACK_IMPORTED_MODULE_1__.useState)('');
    const [showHelp, setShowHelp] = (0,react__WEBPACK_IMPORTED_MODULE_1__.useState)(false);
    const [hydrated, setHydrated] = (0,react__WEBPACK_IMPORTED_MODULE_1__.useState)(false);
    // Tests wait for this before they click, so no click lands before React hydrates.
    (0,react__WEBPACK_IMPORTED_MODULE_1__.useEffect)({
        "Cart.useEffect": ()=>{
            setHydrated(true);
        }
    }["Cart.useEffect"], []);
    function addItem() {
        setItems((prev)=>[
                ...prev,
                {
                    name: `Item ${prev.length + 1}`,
                    price: ITEM_PRICE
                }
            ]);
        setMessage('Item added');
    }
    function total() {
        let sum = 0;
        for (const item of items){
            sum += item.price;
        }
        return sum - sum * discount / 100;
    }
    async function applyCoupon(input) {
        const res = await fetch('/api/coupon', {
            method: 'POST',
            headers: {
                'content-type': 'application/json'
            },
            body: JSON.stringify({
                code: input
            })
        });
        const reply = await res.json();
        if (reply.status === 'ok') {
            setDiscount(reply.percent ?? 0);
            setMessage(`Coupon ${input} applied`);
        } else if (reply.status === 'expired') {
            setDiscount(0);
            setMessage('Coupon expired');
        } else {
            setDiscount(0);
            setMessage('Unknown coupon');
        }
    }
    return /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("section", {
        id: "cart",
        "data-hydrated": hydrated ? 'true' : 'false',
        children: [
            /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("p", {
                id: "count",
                children: [
                    items.length,
                    " item(s)"
                ]
            }, void 0, true, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 62,
                columnNumber: 7
            }, this),
            /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("button", {
                id: "add",
                onClick: addItem,
                children: "Add item"
            }, void 0, false, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 63,
                columnNumber: 7
            }, this),
            /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("input", {
                id: "coupon-input",
                placeholder: "Coupon code",
                value: code,
                onChange: (e)=>setCode(e.target.value)
            }, void 0, false, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 66,
                columnNumber: 7
            }, this),
            /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("button", {
                id: "apply",
                onClick: ()=>applyCoupon(code),
                children: "Apply"
            }, void 0, false, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 72,
                columnNumber: 7
            }, this),
            /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("p", {
                id: "message",
                children: message
            }, void 0, false, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 75,
                columnNumber: 7
            }, this),
            /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("p", {
                id: "total",
                children: formatMoney(total())
            }, void 0, false, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 76,
                columnNumber: 7
            }, this),
            /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)("button", {
                id: "help",
                onClick: ()=>setShowHelp(true),
                children: "Help"
            }, void 0, false, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 77,
                columnNumber: 7
            }, this),
            showHelp && /*#__PURE__*/ (0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)(_Help__WEBPACK_IMPORTED_MODULE_2__["default"], {}, void 0, false, {
                fileName: "C:\\project\\app\\Cart.tsx",
                lineNumber: 80,
                columnNumber: 20
            }, this)
        ]
    }, void 0, true, {
        fileName: "C:\\project\\app\\Cart.tsx",
        lineNumber: 61,
        columnNumber: 5
    }, this);
}
_s(Cart, "7+LXq2OLs+488ljoU1NI/gWKCbg=");
_c = Cart;
var _c;
$RefreshReg$(_c, "Cart");


;
    // Wrapped in an IIFE to avoid polluting the global scope
    ;
    (function () {
        var _a, _b;
        // Legacy CSS implementations will `eval` browser code in a Node.js context
        // to extract CSS. For backwards compatibility, we need to check we're in a
        // browser context before continuing.
        if (typeof self !== 'undefined' &&
            // No-JS mode does not inject these helpers:
            '$RefreshHelpers$' in self) {
            // @ts-ignore __webpack_module__ is global
            var currentExports = module.exports;
            // @ts-ignore __webpack_module__ is global
            var prevSignature = (_b = (_a = module.hot.data) === null || _a === void 0 ? void 0 : _a.prevSignature) !== null && _b !== void 0 ? _b : null;
            // This cannot happen in MainTemplate because the exports mismatch between
            // templating and execution.
            self.$RefreshHelpers$.registerExportsForReactRefresh(currentExports, module.id);
            // A module can be accepted automatically based on its exports, e.g. when
            // it is a Refresh Boundary.
            if (self.$RefreshHelpers$.isReactRefreshBoundary(currentExports)) {
                // Save the previous exports signature on update so we can compare the boundary
                // signatures. We avoid saving exports themselves since it causes memory leaks (https://github.com/vercel/next.js/pull/53797)
                module.hot.dispose(function (data) {
                    data.prevSignature =
                        self.$RefreshHelpers$.getRefreshBoundarySignature(currentExports);
                });
                // Unconditionally accept an update to this module, we'll check if it's
                // still a Refresh Boundary later.
                // @ts-ignore importMeta is replaced in the loader
                module.hot.accept();
                // This field is set when the previous version of this module was a
                // Refresh Boundary, letting us know we need to check for invalidation or
                // enqueue an update.
                if (prevSignature !== null) {
                    // A boundary can become ineligible if its exports are incompatible
                    // with the previous exports.
                    //
                    // For example, if you add/remove/change exports, we'll want to
                    // re-execute the importing modules, and force those components to
                    // re-render. Similarly, if you convert a class component to a
                    // function, we want to invalidate the boundary.
                    if (self.$RefreshHelpers$.shouldInvalidateReactRefreshBoundary(prevSignature, self.$RefreshHelpers$.getRefreshBoundarySignature(currentExports))) {
                        module.hot.invalidate();
                    }
                    else {
                        self.$RefreshHelpers$.scheduleUpdate();
                    }
                }
            }
            else {
                // Since we just executed the code for the module, it's possible that the
                // new exports made it ineligible for being a boundary.
                // We only care about the case when we were _previously_ a boundary,
                // because we already accepted this update (accidental side effect).
                var isNoLongerABoundary = prevSignature !== null;
                if (isNoLongerABoundary) {
                    module.hot.invalidate();
                }
            }
        }
    })();
//# sourceURL=[module]
//# sourceURL=webpack-internal:///(app-pages-browser)/./app/Cart.tsx
