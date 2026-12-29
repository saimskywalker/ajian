import XCTest

@testable import Ajian

/// When the app may end. The app and the person are stood in for.
class ExitGateTests: XCTestCase {
  private var answers: [(ExitGate.Answer) -> Void] = []
  private var offers: [(Bool) -> Void] = []
  private var withdrawn = 0
  private var quits = 0
  /// What a request says while the app ends.
  private var whileQuitting: [Bool] = []

  private func gate(patience: TimeInterval = 60) -> ExitGate {
    var gate: ExitGate!
    gate = ExitGate(
      patience: patience,
      ask: { self.answers.append($0) },
      offer: { self.offers.append($0) },
      withdraw: { self.withdrawn += 1 },
      quit: { [unowned self] in
        self.quits += 1
        self.whileQuitting.append(gate.request())
      })
    return gate
  }

  private func wait(_ seconds: TimeInterval) {
    RunLoop.main.run(until: Date(timeIntervalSinceNow: seconds))
  }

  func testAYesFromTheAppEndsIt() {
    let gate = gate()
    XCTAssertFalse(gate.request())
    answers[0](.exit)
    XCTAssertEqual(quits, 1)
    XCTAssertEqual(whileQuitting, [true])
  }

  func testAfterARefusedExitTheAppIsAskedAgain() {
    let gate = gate()
    XCTAssertFalse(gate.request())
    answers[0](.exit)
    // Still running, so an erase may have begun since.
    XCTAssertFalse(gate.request())
    XCTAssertEqual(answers.count, 2)
    answers[1](.cancel)
    XCTAssertEqual(quits, 1)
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
    XCTAssertEqual(whileQuitting, [true])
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

  func testALateYesIsAskedForAgain() {
    let gate = gate(patience: 0.05)
    XCTAssertFalse(gate.request())
    wait(0.3)
    answers[0](.exit)
    XCTAssertEqual(withdrawn, 1)
    XCTAssertEqual(quits, 0)
    XCTAssertEqual(answers.count, 2)
    answers[1](.exit)
    XCTAssertEqual(quits, 1)
  }

  func testALateYesDoesNotOverruleThePersonWhoWaits() {
    let gate = gate(patience: 0.05)
    XCTAssertFalse(gate.request())
    wait(0.3)
    offers[0](false)
    answers[0](.exit)
    XCTAssertEqual(quits, 0)
    XCTAssertEqual(answers.count, 1)
    XCTAssertFalse(gate.request())
    answers[1](.exit)
    XCTAssertEqual(quits, 1)
  }

  func testAPressOnAnOldQuestionIsNoAnswerToTheNext() {
    let gate = gate()
    XCTAssertFalse(gate.request())
    answers[0](.unclear)
    // The person answers, and a second press comes in after the next question.
    offers[0](false)
    XCTAssertFalse(gate.request())
    answers[1](.unclear)
    offers[0](true)
    XCTAssertEqual(quits, 0)
    offers[1](true)
    XCTAssertEqual(quits, 1)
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
