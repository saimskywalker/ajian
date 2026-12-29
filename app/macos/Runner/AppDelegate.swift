import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  /// Waiting for the app to say whether it may be closed.
  private var asking = false
  private var mayExit = false

  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return true
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }

  // Asks the app, as Flutter's own delegate does. That one takes a second
  // request that comes before the first is answered for a yes, and would cut
  // off an erase.
  override func applicationShouldTerminate(
    _ sender: NSApplication
  ) -> NSApplication.TerminateReply {
    if mayExit { return .terminateNow }
    if asking { return .terminateCancel }
    guard let flutter = mainFlutterWindow?.contentViewController as? FlutterViewController else {
      return .terminateNow
    }
    asking = true
    FlutterMethodChannel(
      name: "flutter/platform",
      binaryMessenger: flutter.engine.binaryMessenger,
      codec: FlutterJSONMethodCodec.sharedInstance()
    ).invokeMethod("System.requestAppExit", arguments: nil) { [weak self] reply in
      self?.asking = false
      let answer = (reply as? [String: Any])?["response"] as? String
      if answer == "cancel" { return }
      self?.mayExit = true
      sender.terminate(nil)
    }
    return .terminateCancel
  }
}
