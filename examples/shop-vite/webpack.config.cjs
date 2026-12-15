// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
//
// The same frontend under webpack-dev-server instead of Vite, for RelicDig's
// test of webpack's default development devtool (relicdig.webpack.yaml).
// There is no `devtool` key: in development mode webpack then uses `eval`,
// which wraps each module in an `eval` string with a `sourceURL` and no
// source map.
const HtmlWebpackPlugin = require('html-webpack-plugin');

module.exports = {
  mode: 'development',
  entry: './frontend/src/main.tsx',
  resolve: { extensions: ['.tsx', '.ts', '.js'] },
  module: {
    rules: [
      {
        test: /\.tsx?$/,
        exclude: /node_modules/,
        loader: 'babel-loader',
        options: {
          // Only these options: no Babel config file is read.
          babelrc: false,
          configFile: false,
          presets: [['@babel/preset-react', { runtime: 'automatic' }], '@babel/preset-typescript'],
        },
      },
    ],
  },
  // webpack's own CSS support, for main.tsx's `import './styles.css'`.
  experiments: { css: true },
  plugins: [
    // frontend/index.html loads /src/main.tsx the Vite way; webpack's page
    // loads the bundle instead.
    new HtmlWebpackPlugin({
      templateContent:
        '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Shop</title></head><body><div id="root"></div></body></html>',
    }),
  ],
  devServer: { host: '127.0.0.1', client: { overlay: false } },
};
