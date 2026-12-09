// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// iOS 后台保活（尽力而为）：
// iOS 不允许普通 App 无限后台运行 TCP 监听。这里用 UIApplication.beginBackgroundTask
// 在切入后台时申请额外执行时间并周期性续期，尽量延长文件传输窗口；
// 无法像 Android 前台服务那样无限常驻（需 VoIP/音频等后台权限与 Apple 审核）。
import Foundation
import Security
import Tauri
import UIKit
import UserNotifications
import WebKit

class LanKeepalivePlugin: Plugin, UNUserNotificationCenterDelegate {
  private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
  private var renewalTimer: Timer?
  private var active: Bool = false

  public override func load(webview: WKWebView) {
    UNUserNotificationCenter.current().delegate = self
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(appDidEnterBackground),
      name: UIApplication.didEnterBackgroundNotification,
      object: nil
    )
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(appDidBecomeActive),
      name: UIApplication.didBecomeActiveNotification,
      object: nil
    )
  }

  @objc private func appDidEnterBackground() {
    if active { beginBackgroundTask() }
  }

  @objc private func appDidBecomeActive() {
    endBackgroundTask()
  }

  private func beginBackgroundTask() {
    guard backgroundTask == .invalid else { return }
    backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "jc-lan-transfer") { [weak self] in
      self?.endBackgroundTask()
    }
    // 每 30s 检查剩余时间并续期，尽量延长后台窗口
    renewalTimer?.invalidate()
    renewalTimer = Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { [weak self] _ in
      guard let self = self else { return }
      let remaining = UIApplication.shared.backgroundTimeRemaining
      if remaining < 60 {
        self.endBackgroundTask()
        self.beginBackgroundTask()
      }
    }
  }

  private func endBackgroundTask() {
    renewalTimer?.invalidate()
    renewalTimer = nil
    if backgroundTask != .invalid {
      UIApplication.shared.endBackgroundTask(backgroundTask)
      backgroundTask = .invalid
    }
  }

  public override func handle(_ commandName: String, payload: Any?, invoke: Invoke) {
    switch commandName {
    case "start":
      active = true
      if UIApplication.shared.applicationState == .background { beginBackgroundTask() }
      invoke.resolve()
    case "stop":
      active = false
      endBackgroundTask()
      invoke.resolve()
    case "is_active":
      invoke.resolve(active)
    case "installation_id":
      invoke.resolve(["id": stableInstallationId()])
    case "show_notification":
      showNotification(payload: payload, invoke: invoke)
    case "set_badge":
      let args = payload as? [String: Any] ?? [:]
      let count = max(0, args["count"] as? Int ?? 0)
      DispatchQueue.main.async { UIApplication.shared.applicationIconBadgeNumber = count }
      invoke.resolve()
    default:
      invoke.reject("unknown command")
    }
  }

  private func stableInstallationId() -> String {
    let service = "cc.openjc.jcshell.lan"
    let account = "installation-id"
    var query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: account,
      kSecReturnData as String: true,
    ]
    var item: CFTypeRef?
    if SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
       let data = item as? Data,
       let value = String(data: data, encoding: .utf8), !value.isEmpty {
      return value
    }
    let identifier = UIDevice.current.identifierForVendor?.uuidString ?? UUID().uuidString
    var add = query
    add.removeValue(forKey: kSecReturnData as String)
    add[kSecValueData as String] = Data(identifier.utf8)
    if SecItemAdd(add as CFDictionary, nil) == errSecDuplicateItem {
      var existing: CFTypeRef?
      if SecItemCopyMatching(query as CFDictionary, &existing) == errSecSuccess,
         let data = existing as? Data,
         let value = String(data: data, encoding: .utf8), !value.isEmpty {
        return value
      }
    }
    return identifier
  }

  private func showNotification(payload: Any?, invoke: Invoke) {
    let args = payload as? [String: Any] ?? [:]
    let content = UNMutableNotificationContent()
    content.title = args["title"] as? String ?? "JC Shell"
    content.body = args["body"] as? String ?? "收到新的文件互传消息"
    content.sound = .default
    content.badge = max(1, UIApplication.shared.applicationIconBadgeNumber + 1)
    if let deepLink = args["deepLink"] as? String, !deepLink.isEmpty {
      content.userInfo["deepLink"] = deepLink
    }

    let request = UNNotificationRequest(
      identifier: UUID().uuidString,
      content: content,
      trigger: nil
    )
    let center = UNUserNotificationCenter.current()
    center.requestAuthorization(options: [.alert, .sound, .badge]) { granted, error in
      if let error = error {
        DispatchQueue.main.async { invoke.reject("通知权限请求失败: \(error.localizedDescription)") }
        return
      }
      guard granted else {
        DispatchQueue.main.async { invoke.reject("未允许 JC Shell 发送通知") }
        return
      }
      center.add(request) { error in
        DispatchQueue.main.async {
          if let error = error {
            invoke.reject("发送通知失败: \(error.localizedDescription)")
          } else {
            invoke.resolve()
          }
        }
      }
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    willPresent notification: UNNotification,
    withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
  ) {
    if #available(iOS 14.0, *) {
      completionHandler([.banner, .sound, .badge])
    } else {
      completionHandler([.alert, .sound, .badge])
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping () -> Void
  ) {
    defer { completionHandler() }
    guard
      let deepLink = response.notification.request.content.userInfo["deepLink"] as? String,
      let url = URL(string: deepLink)
    else { return }
    DispatchQueue.main.async {
      UIApplication.shared.open(url)
    }
  }
}

@_cdecl("init_plugin_lan_keepalive")
func initPluginLanKeepalive() -> Plugin {
  return LanKeepalivePlugin()
}
