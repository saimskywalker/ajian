import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  private var gate: ExitGate?

  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return true
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }

  // Flutter's own delegate takes a second request that comes before the first
  // is answered for a yes, and would cut off an erase. Before the app is ready
  // there can be no erase, so its way out is kept until then.
  override func applicationShouldTerminate(
    _ sender: NSApplication
  ) -> NSApplication.TerminateReply {
    guard let gate = gate else { return super.applicationShouldTerminate(sender) }
    return gate.request() ? .terminateNow : .terminateCancel
  }

  /// Asks the app in `controller` before every exit, from the moment it says
  /// that it is ready. It then also sends the words of the native question.
  func guardExit(of controller: FlutterViewController, in window: NSWindow) {
    let messenger = controller.engine.binaryMessenger
    let question = ExitQuestion(window: window)
    FlutterMethodChannel(name: "ajian/exit", binaryMessenger: messenger)
      .setMethodCallHandler { [weak self] call, result in
        guard call.method == "ready", let words = call.arguments as? [String: String] else {
          result(FlutterMethodNotImplemented)
          return
        }
        question.words = words
        if self?.gate == nil {
          self?.gate = ExitGate(
            ask: { answer in Self.askApp(messenger, answer) },
            offer: question.show,
            withdraw: question.hide,
            quit: { NSApp.terminate(nil) })
        }
        result(nil)
      }
  }

  private static func askApp(
    _ messenger: FlutterBinaryMessenger, _ answer: @escaping (ExitGate.Answer) -> Void
  ) {
    FlutterMethodChannel(
      name: "flutter/platform",
      binaryMessenger: messenger,
      codec: FlutterJSONMethodCodec.sharedInstance()
    ).invokeMethod("System.requestAppExit", arguments: nil) { reply in
      switch (reply as? [String: Any])?["response"] as? String {
      case "exit": answer(.exit)
      case "cancel": answer(.cancel)
      default: answer(.unclear)
      }
    }
  }
}

/// Decides whether the app may end. Nothing but a clear yes, from the app or
/// from the person, ends it.
final class ExitGate {
  enum Answer { case exit, cancel, unclear }

  private let patience: TimeInterval
  private let ask: (@escaping (Answer) -> Void) -> Void
  private let offer: (@escaping (Bool) -> Void) -> Void
  private let withdraw: () -> Void
  private let quit: () -> Void

  private var mayExit = false
  /// Waiting for the app to answer, and whether that takes too long.
  private var asking = false
  private var late = false
  private var offering = false
  private var round = 0

  /// `ask` asks the app. `offer` asks the person whether to quit without its
  /// answer, and `withdraw` takes that question back.
  init(
    patience: TimeInterval = 10,
    ask: @escaping (@escaping (Answer) -> Void) -> Void,
    offer: @escaping (@escaping (Bool) -> Void) -> Void,
    withdraw: @escaping () -> Void,
    quit: @escaping () -> Void
  ) {
    self.patience = patience
    self.ask = ask
    self.offer = offer
    self.withdraw = withdraw
    self.quit = quit
  }

  /// Someone wants the app to end. True when it may, at once.
  func request() -> Bool {
    if mayExit { return true }
    if offering { return false }
    if asking {
      if late { offerToQuit() }
      return false
    }
    asking = true
    late = false
    round += 1
    let current = round
    ask { [weak self] answer in self?.answered(answer) }
    DispatchQueue.main.asyncAfter(deadline: .now() + patience) { [weak self] in
      guard let self = self, self.asking, self.round == current else { return }
      self.late = true
      self.offerToQuit()
    }
    return false
  }

  private func answered(_ answer: Answer) {
    asking = false
    if answer == .unclear {
      offerToQuit()
      return
    }
    if offering {
      offering = false
      withdraw()
    }
    if answer == .exit { leave() }
  }

  private func offerToQuit() {
    if offering { return }
    offering = true
    offer { [weak self] yes in
      // Taken back in the meantime.
      guard let self = self, self.offering else { return }
      self.offering = false
      if yes { self.leave() }
    }
  }

  private func leave() {
    mayExit = true
    quit()
  }
}

/// The question whether to quit although the app does not answer.
private final class ExitQuestion {
  var words: [String: String] = [:]
  private weak var window: NSWindow?
  private var alert: NSAlert?

  init(window: NSWindow) {
    self.window = window
  }

  func show(_ answer: @escaping (Bool) -> Void) {
    guard let window = window else { return answer(false) }
    let alert = NSAlert()
    alert.alertStyle = .critical
    alert.messageText = words["title"] ?? ""
    alert.informativeText = words["body"] ?? ""
    // The first button is the one that Enter presses.
    alert.addButton(withTitle: words["wait"] ?? "")
    alert.addButton(withTitle: words["quit"] ?? "").hasDestructiveAction = true
    self.alert = alert
    window.makeKeyAndOrderFront(nil)
    alert.beginSheetModal(for: window) { [weak self] response in
      self?.alert = nil
      answer(response == .alertSecondButtonReturn)
    }
  }

  func hide() {
    guard let sheet = alert?.window else { return }
    window?.endSheet(sheet, returnCode: .abort)
  }
}
