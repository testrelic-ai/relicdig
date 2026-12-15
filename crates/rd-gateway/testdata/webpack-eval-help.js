"use strict";
/*
 * ATTENTION: The "eval" devtool has been used (maybe by default in mode: "development").
 * This devtool is neither made for production nor for readable output files.
 * It uses "eval()" calls to create a separate source file in the browser devtools.
 * If you are trying to read the output file, select a different devtool (https://webpack.js.org/configuration/devtool/)
 * or disable the default devtool with "devtool: false".
 * If you are looking for production-ready output files, see mode: "production" (https://webpack.js.org/configuration/mode/).
 */
(Array.isArray(self["webpackChunkreact_webpack_probe"]) ? self["webpackChunkreact_webpack_probe"] : (self["webpackChunkreact_webpack_probe"] = [])).push([["src_Help_tsx"],{

/***/ "./src/Help.tsx"
/*!**********************!*\
  !*** ./src/Help.tsx ***!
  \**********************/
(__unused_webpack_module, __webpack_exports__, __webpack_require__) {

eval("{__webpack_require__.r(__webpack_exports__);\n/* harmony export */ __webpack_require__.d(__webpack_exports__, {\n/* harmony export */   \"default\": () => (/* binding */ Help)\n/* harmony export */ });\n/* harmony import */ var react__WEBPACK_IMPORTED_MODULE_0__ = __webpack_require__(/*! react */ \"./node_modules/react/index.js\");\n/* harmony import */ var react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__ = __webpack_require__(/*! react/jsx-dev-runtime */ \"./node_modules/react/jsx-dev-runtime.js\");\n\n\nfunction Help() {\n  const [topic, setTopic] = (0,react__WEBPACK_IMPORTED_MODULE_0__.useState)('coupons');\n  function next() {\n    if (topic === 'coupons') {\n      setTopic('shipping');\n    } else {\n      setTopic('coupons');\n    }\n  }\n  return /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"section\", {\n    id: \"help-panel\",\n    children: [/*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"h2\", {\n      id: \"help-title\",\n      children: [\"Help: \", topic]\n    }, void 0, true), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"p\", {\n      children: \"SAVE10 takes 10% off. OLD5 has expired.\"\n    }, void 0, false), /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"button\", {\n      id: \"help-next\",\n      onClick: next,\n      children: \"Next topic\"\n    }, void 0, false)]\n  }, void 0, true);\n}\n\n//# sourceURL=webpack://react-webpack-probe/./src/Help.tsx?\n}");

/***/ }

},
/******/ __webpack_require__ => { // webpackRuntimeModules
/******/ /* webpack/runtime/hot module replacement loaded chunk version|src_Help_tsx */
/******/ __webpack_require__.hmrL["src_Help_tsx"] = "b4a063d8d4a867c59714";
/******/ 
/******/ }
]);