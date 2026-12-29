import XCTest

@testable import Ajian

/// When the app may end. The app and the person are stood in for.
class ExitGateTests: XCTestCase {
  private var answers: [(ExitGate.Answer) -> Void] = []
  private var offers: [(Bool) -> Void] = []
  private var withdrawn = 0
  private var quits = 0

  private func gate(patience: TimeInterval = 60) -> ExitGate {
    ExitGate(
      patience: patience,
      ask: { self.answers.append($0) },
      offer: { self.offers.append($0) },
      withdraw: { self.withdrawn += 1 },
      quit: { self.quits += 1 })
  }

  private func wait(_ seconds: TimeInterval) {
    RunLoop.main.run(until: Date(timeIntervalSinceNow: seconds))
  }

  func testAYesFromTheAppEndsIt() {
    let gate = gate()
    XCTAssertFalse(gate.request())
    answers[0](.exit)
    XCTAssertEqual(quits, 1)
    XCTAssertTrue(gate.request())
  }

  func testASecondRequestIsNoYes() {
    let gate = gate()
    XCTAssertFalse(gate.request())
    XCTAssertFalse(gate.request())
    XCTAssertEqual(answers.count, 1)
    answers[0](.cancel)
    XCTAssertEqual(quits, 0)
    XCTAssertFalse(gate.request())
    XCTAssertEqual(answers.count, 2)
    XCTAssertTrue(offers.isEmpty)
  }

  func testNoAnswerLeadsToAQuestionAndNeverToASilentExit() {
    let gate = gate(patience: 0.05)
    XCTAssertFalse(gate.request())
    XCTAssertTrue(offers.isEmpty)
    wait(0.3)
    XCTAssertEqual(offers.count, 1)
    XCTAssertFalse(gate.request())
    XCTAssertEqual(offers.count, 1)
    XCTAssertEqual(quits, 0)
    // The person waits, and later asks once more.
    offers[0](false)
    XCTAssertEqual(quits, 0)
    XCTAssertFalse(gate.request())
    XCTAssertEqual(offers.count, 2)
    offers[1](true)
    XCTAssertEqual(quits, 1)
    XCTAssertTrue(gate.request())
  }

  func testALateAnswerTakesTheQuestionBack() {
    let gate = gate(patience: 0.05)
    XCTAssertFalse(gate.request())
    wait(0.3)
    answers[0](.cancel)
    XCTAssertEqual(withdrawn, 1)
    // A press that crossed with the answer no longer counts.
    offers[0](true)
    XCTAssertEqual(quits, 0)
    XCTAssertFalse(gate.request())
    XCTAssertEqual(answers.count, 2)
  }

  func testAnErrorIsNoYes() {
    let gate = gate()
    XCTAssertFalse(gate.request())
    answers[0](.unclear)
    XCTAssertEqual(quits, 0)
    XCTAssertEqual(offers.count, 1)
  }

  func testAnOldWaitDoesNotDisturbANewRequest() {
    let gate = gate(patience: 0.4)
    XCTAssertFalse(gate.request())
    answers[0](.cancel)
    wait(0.25)
    XCTAssertFalse(gate.request())
    wait(0.25)
    XCTAssertTrue(offers.isEmpty)
  }
}
