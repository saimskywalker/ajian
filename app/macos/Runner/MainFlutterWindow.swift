import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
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

    super.awakeFromNib()
  }
}
