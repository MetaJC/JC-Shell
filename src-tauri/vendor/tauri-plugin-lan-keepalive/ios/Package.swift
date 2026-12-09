// swift-tools-version:5.3
// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT

import PackageDescription

let package = Package(
  name: "tauri-plugin-lan-keepalive",
  platforms: [
    .iOS(.v13),
  ],
  products: [
    .library(
      name: "tauri-plugin-lan-keepalive",
      type: .static,
      targets: ["tauri-plugin-lan-keepalive"])
  ],
  dependencies: [
    .package(name: "Tauri", path: "../.tauri/tauri-api")
  ],
  targets: [
    .target(
      name: "tauri-plugin-lan-keepalive",
      dependencies: [.byName(name: "Tauri")],
      path: "Sources")
  ]
)
