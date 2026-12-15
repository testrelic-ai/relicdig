/*
 * ATTENTION: The "eval" devtool has been used (maybe by default in mode: "development").
 * This devtool is neither made for production nor for readable output files.
 * It uses "eval()" calls to create a separate source file in the browser devtools.
 * If you are trying to read the output file, select a different devtool (https://webpack.js.org/configuration/devtool/)
 * or disable the default devtool with "devtool: false".
 * If you are looking for production-ready output files, see mode: "production" (https://webpack.js.org/configuration/mode/).
 */
/******/ (() => { // webpackBootstrap
/******/ 	"use strict";
/******/ 	var __webpack_modules__ = ({

/***/ "./src/App.tsx"
/*!*********************!*\
  !*** ./src/App.tsx ***!
  \*********************/
(__unused_webpack_module, __webpack_exports__, __webpack_require__) {

eval("{__webpack_require__.r(__webpack_exports__);\n/* harmony export */ __webpack_require__.d(__webpack_exports__, {\n/* harmony export */   couponResult: () => (/* binding */ couponResult),\n/* harmony export */   \"default\": () => (/* binding */ App),\n/* harmony export */   total: () => (/* binding */ total)\n/* harmony export */ });\n/* harmony import */ var react__WEBPACK_IMPORTED_MODULE_0__ = __webpack_require__(/*! react */ \"./node_modules/react/index.js\");\n/* harmony import */ var react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__ = __webpack_require__(/*! react/jsx-dev-runtime */ \"./node_modules/react/jsx-dev-runtime.js\");\n\n\n// Loaded on demand (its own webpack chunk), so only the help test runs it.\n\nconst Help = /*#__PURE__*/(0,react__WEBPACK_IMPORTED_MODULE_0__.lazy)(() => __webpack_require__.e(/*! import() */ \"src_Help_tsx\").then(() => (__webpack_require__(/*! ./Help */ \"./src/Help.tsx\"))));\nfunction couponResult(code) {\n  switch (code.trim().toUpperCase()) {\n    case 'SAVE10':\n      return {\n        status: 'ok',\n        percent: 10\n      };\n    case 'OLD5':\n      return {\n        status: 'expired',\n        percent: 0\n      };\n    default:\n      return {\n        status: 'unknown',\n        percent: 0\n      };\n  }\n}\nfunction total(lines, percent) {\n  const sum = lines.reduce((acc, line) => acc + line.price, 0);\n  if (percent > 0) {\n    return (sum * (100 - percent) / 100).toFixed(2);\n  }\n  return sum.toFixed(2);\n}\nfunction App() {\n  const [lines, setLines] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)([]);\n  const [percent, setPercent] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)(0);\n  const [code, setCode] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)('');\n  const [message, setMessage] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)('');\n  const [ready, setReady] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)(false);\n  const [showHelp, setShowHelp] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)(false);\n  (0,react__WEBPACK_IMPORTED_MODULE_0__.useEffect)(() => {\n    setReady(true);\n  }, []);\n  function addItem() {\n    setLines(prev => [...prev, {\n      name: 'Widget',\n      price: 25\n    }]);\n  }\n  function applyCoupon() {\n    const result = couponResult(code);\n    if (result.status === 'ok') {\n      setPercent(result.percent);\n      setMessage(`Coupon ${code} applied`);\n    } else if (result.status === 'expired') {\n      setMessage('Coupon expired');\n    } else {\n      setMessage('Unknown coupon');\n    }\n  }\n  return /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"main\", {\n    id: \"cart\",\n    \"data-ready\": ready ? 'true' : 'false',\n    children: [/*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"h1\", {\n      children: \"Shop\"\n    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"button\", {\n      id: \"add\",\n      onClick: addItem,\n      children: \"Add widget\"\n    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"p\", {\n      children: [\"Items: \", /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"span\", {\n        id: \"count\",\n        children: lines.length\n      }, void 0, false)]\n    }, void 0, true), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"p\", {\n      children: [\"Total: $\", /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"span\", {\n        id: \"total\",\n        children: total(lines, percent)\n      }, void 0, false)]\n    }, void 0, true), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"input\", {\n      id: \"coupon\",\n      value: code,\n      onChange: e => setCode(e.target.value)\n    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"button\", {\n      id: \"apply\",\n      onClick: applyCoupon,\n      children: \"Apply\"\n    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"p\", {\n      id: \"message\",\n      children: message\n    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"button\", {\n      id: \"help\",\n      onClick: () => setShowHelp(true),\n      children: \"Help\"\n    }, void 0, false), showHelp && /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(react__WEBPACK_IMPORTED_MODULE_0__.Suspense, {\n      fallback: /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"p\", {\n        children: \"Loading help...\"\n      }, void 0, false),\n      children: /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(Help, {}, void 0, false)\n    }, void 0, false)]\n  }, void 0, true);\n}\n\n//# sourceURL=webpack://react-webpack-probe/./src/App.tsx?\n}");

/***/ },

/***/ "./src/index.tsx"
/*!***********************!*\
  !*** ./src/index.tsx ***!
  \***********************/
(__unused_webpack_module, __webpack_exports__, __webpack_require__) {

eval("{__webpack_require__.r(__webpack_exports__);\n/* harmony import */ var react_dom_client__WEBPACK_IMPORTED_MODULE_0__ = __webpack_require__(/*! react-dom/client */ \"./node_modules/react-dom/client.js\");\n/* harmony import */ var _App__WEBPACK_IMPORTED_MODULE_1__ = __webpack_require__(/*! ./App */ \"./src/App.tsx\");\n/* harmony import */ var react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_2__ = __webpack_require__(/*! react/jsx-dev-runtime */ \"./node_modules/react/jsx-dev-runtime.js\");\n\n\n\nconst el = document.getElementById('root');\nif (el) {\n  (0,react_dom_client__WEBPACK_IMPORTED_MODULE_0__.createRoot)(el).render(/*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_2__.jsxDEV)(_App__WEBPACK_IMPORTED_MODULE_1__[\"default\"], {}, void 0, false));\n}\n\n//# sourceURL=webpack://react-webpack-probe/./src/index.tsx?\n}");

/***/ },

/***/ "./node_modules/react/index.js"
/*!*************************************!*\
  !*** ./node_modules/react/index.js ***!
  \*************************************/
(module, __unused_webpack_exports, __webpack_require__) {

eval("{\n\nif (false) // removed by dead control flow\n{} else {\n  module.exports = __webpack_require__(/*! ./cjs/react.development.js */ \"./node_modules/react/cjs/react.development.js\");\n}\n\n\n//# sourceURL=webpack://react-webpack-probe/./node_modules/react/index.js?\n}");

/***/ },

/******/ 	});
/******/ })()
