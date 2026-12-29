import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow, NSWindowDelegate {
  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    self.contentViewController = flutterViewController

    // The layout needs at least this much room (docs/DESIGN.md, section 3).
    self.minSize = NSSize(width: 1024, height: 700)
    self.setContentSize(NSSize(width: 1280, height: 860))
    self.center()
    // Restores the size and position of the last run, when there was one.
    self.setFrameAutosaveName("AjianMainWindow")

    RegisterGeneratedPlugins(registry: flutterViewController)

    self.delegate = self
    (NSApp.delegate as? AppDelegate)?.guardExit(of: flutterViewController, in: self)

    super.awakeFromNib()
  }

  // Closing the window ends the app. Going through terminate asks the app
  // first, so an erase that runs is not cut off without a word.
  func windowShouldClose(_ sender: NSWindow) -> Bool {
    NSApp.terminate(sender)
    return false
  }
}
