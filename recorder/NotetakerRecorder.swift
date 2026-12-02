// Notetaker recorder: records the microphone and/or the computer's own sound
// (other people on a Zoom/Meet/Teams call) into two separate files.
//
//   notetaker-recorder --mic mic.caf --system system.caf
//   notetaker-recorder --check        (report permissions, never prompts)
//
// Prints one JSON object per line on stdout: started / level / error / stopped.
// Stops cleanly on SIGINT, SIGTERM, or when stdin is closed.

import AVFoundation
import CoreGraphics
import CoreMedia
import Foundation
import ScreenCaptureKit

setvbuf(stdout, nil, _IOLBF, 0)

func emit(_ dict: [String: Any]) {
    if let data = try? JSONSerialization.data(withJSONObject: dict),
       let line = String(data: data, encoding: .utf8) {
        print(line)
        fflush(stdout)
    }
}

func fail(_ code: String, _ message: String) -> Never {
    emit(["event": "error", "code": code, "message": message])
    exit(1)
}

let target = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16_000,
                           channels: 1, interleaved: false)!

func rms(_ buffer: AVAudioPCMBuffer) -> Float {
    guard let data = buffer.floatChannelData, buffer.frameLength > 0 else { return 0 }
    let n = Int(buffer.frameLength)
    var sum: Float = 0
    for i in 0..<n { sum += data[0][i] * data[0][i] }
    return (sum / Float(n)).squareRoot()
}

/// Converts any incoming audio to 16 kHz mono and appends it to a CAF file.
final class TrackWriter {
    let url: URL
    private var file: AVAudioFile?
    private var converter: AVAudioConverter?
    private let lock = NSLock()
    private(set) var level: Float = 0

    init(url: URL) { self.url = url }

    func write(_ input: AVAudioPCMBuffer) {
        lock.lock(); defer { lock.unlock() }
        do {
            if file == nil {
                let settings: [String: Any] = [
                    AVFormatIDKey: kAudioFormatLinearPCM,
                    AVSampleRateKey: 16_000,
                    AVNumberOfChannelsKey: 1,
                    AVLinearPCMBitDepthKey: 16,
                    AVLinearPCMIsFloatKey: false,
                    AVLinearPCMIsBigEndianKey: false,
                ]
                file = try AVAudioFile(forWriting: url, settings: settings,
                                       commonFormat: .pcmFormatFloat32, interleaved: false)
            }
            if converter == nil || converter!.inputFormat != input.format {
                converter = AVAudioConverter(from: input.format, to: target)
            }
            guard let converter = converter else { return }
            let ratio = target.sampleRate / input.format.sampleRate
            let capacity = AVAudioFrameCount(Double(input.frameLength) * ratio) + 64
            guard let out = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return }
            var given = false
            var error: NSError?
            converter.convert(to: out, error: &error) { _, status in
                if given { status.pointee = .noDataNow; return nil }
                given = true
                status.pointee = .haveData
                return input
            }
            if out.frameLength > 0 {
                level = rms(out)
                try file?.write(from: out)
            }
        } catch {
            emit(["event": "error", "code": "write", "message": "\(error.localizedDescription)"])
        }
    }

    func close() {
        lock.lock(); defer { lock.unlock() }
        file = nil  // AVAudioFile finalises the file when released
    }
}

// MARK: - Arguments

var micPath: String?
var systemPath: String?
var checkOnly = false
var args = CommandLine.arguments.dropFirst().makeIterator()
while let arg = args.next() {
    switch arg {
    case "--mic": micPath = args.next()
    case "--system": systemPath = args.next()
    case "--check": checkOnly = true
    default: fail("usage", "Unknown option \(arg)")
    }
}

func micStatus() -> String {
    switch AVCaptureDevice.authorizationStatus(for: .audio) {
    case .authorized: return "granted"
    case .denied, .restricted: return "denied"
    default: return "ask"
    }
}

if checkOnly {
    emit(["event": "check", "mic": micStatus(),
          "system": CGPreflightScreenCaptureAccess() ? "granted" : "ask"])
    exit(0)
}
if micPath == nil && systemPath == nil { fail("usage", "Nothing to record") }

// MARK: - Permissions

if micPath != nil {
    if micStatus() == "ask" {
        let wait = DispatchSemaphore(value: 0)
        AVCaptureDevice.requestAccess(for: .audio) { _ in wait.signal() }
        wait.wait()
    }
    if micStatus() != "granted" {
        fail("mic_permission", "Microphone access is not allowed")
    }
}
if systemPath != nil && !CGPreflightScreenCaptureAccess() {
    _ = CGRequestScreenCaptureAccess()  // shows the macOS permission prompt once
    fail("system_permission", "Screen & System Audio Recording access is not allowed")
}

// MARK: - Microphone

let micWriter = micPath.map { TrackWriter(url: URL(fileURLWithPath: $0)) }
let engine = AVAudioEngine()
if let micWriter = micWriter {
    let input = engine.inputNode
    let format = input.outputFormat(forBus: 0)
    if format.sampleRate == 0 || format.channelCount == 0 {
        fail("no_mic", "No microphone was found")
    }
    input.installTap(onBus: 0, bufferSize: 4096, format: format) { buffer, _ in
        micWriter.write(buffer)
    }
    do { try engine.start() } catch {
        fail("no_mic", "The microphone could not be started: \(error.localizedDescription)")
    }
}

// MARK: - Computer sound (ScreenCaptureKit, audio only)

final class SystemAudio: NSObject, SCStreamOutput, SCStreamDelegate {
    let writer: TrackWriter
    var stream: SCStream?
    init(writer: TrackWriter) { self.writer = writer }

    func stream(_ stream: SCStream, didOutputSampleBuffer sb: CMSampleBuffer,
                of type: SCStreamOutputType) {
        guard type == .audio, sb.isValid,
              let desc = CMSampleBufferGetFormatDescription(sb),
              let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(desc),
              let format = AVAudioFormat(streamDescription: asbd) else { return }
        let frames = AVAudioFrameCount(CMSampleBufferGetNumSamples(sb))
        guard frames > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames) else { return }
        buffer.frameLength = frames
        let status = CMSampleBufferCopyPCMDataIntoAudioBufferList(
            sb, at: 0, frameCount: Int32(frames), into: buffer.mutableAudioBufferList)
        if status == noErr { writer.write(buffer) }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        emit(["event": "error", "code": "system_stopped",
              "message": "Computer sound recording stopped: \(error.localizedDescription)"])
    }
}

let systemWriter = systemPath.map { TrackWriter(url: URL(fileURLWithPath: $0)) }
var systemAudio: SystemAudio?
let captureQueue = DispatchQueue(label: "notetaker.system-audio")

func startSystemAudio(_ writer: TrackWriter, then done: @escaping () -> Void) {
    SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { content, error in
        guard let display = content?.displays.first else {
            fail("system_permission",
                 "Computer sound can't be recorded: \(error?.localizedDescription ?? "no display")")
        }
        let filter = SCContentFilter(display: display, excludingApplications: [],
                                     exceptingWindows: [])
        let config = SCStreamConfiguration()
        config.capturesAudio = true
        config.excludesCurrentProcessAudio = true
        config.sampleRate = 16_000
        config.channelCount = 1
        config.width = 2  // we only want sound; keep the picture as small as possible
        config.height = 2
        config.minimumFrameInterval = CMTime(value: 1, timescale: 1)
        let handler = SystemAudio(writer: writer)
        let stream = SCStream(filter: filter, configuration: config, delegate: handler)
        do {
            try stream.addStreamOutput(handler, type: .audio, sampleHandlerQueue: captureQueue)
            try stream.addStreamOutput(handler, type: .screen, sampleHandlerQueue: captureQueue)
        } catch {
            fail("system_start", "Computer sound can't be recorded: \(error.localizedDescription)")
        }
        handler.stream = stream
        systemAudio = handler
        stream.startCapture { error in
            if let error = error {
                fail("system_start", "Computer sound can't be recorded: \(error.localizedDescription)")
            }
            done()
        }
    }
}

// MARK: - Run until told to stop

let startedAt = Date()
var stopping = false

func stopAll() {
    if stopping { return }
    stopping = true
    if micWriter != nil {
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
    }
    micWriter?.close()
    let finish = {
        systemWriter?.close()
        emit(["event": "stopped", "seconds": Date().timeIntervalSince(startedAt)])
        exit(0)
    }
    if let stream = systemAudio?.stream {
        stream.stopCapture { _ in finish() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 3) { finish() }
    } else {
        finish()
    }
}

// Stop and save on Ctrl-C, on "quit", and when the Terminal window is closed.
let signalSources = [SIGINT, SIGTERM, SIGHUP].map { sig -> DispatchSourceSignal in
    signal(sig, SIG_IGN)
    let source = DispatchSource.makeSignalSource(signal: sig, queue: .main)
    source.setEventHandler { stopAll() }
    source.resume()
    return source
}

// If the app that started us goes away, stdin closes: stop and save.
DispatchQueue.global().async {
    while readLine() != nil {}
    DispatchQueue.main.async { stopAll() }
}

let levelTimer = DispatchSource.makeTimerSource(queue: .main)
levelTimer.schedule(deadline: .now() + 0.25, repeating: 0.25)
levelTimer.setEventHandler {
    var event: [String: Any] = ["event": "level",
                                "seconds": Date().timeIntervalSince(startedAt)]
    if let w = micWriter { event["mic"] = w.level }
    if let w = systemWriter { event["system"] = w.level }
    emit(event)
}

func announceStart() {
    emit(["event": "started", "mic": micWriter != nil, "system": systemWriter != nil])
    levelTimer.resume()
}

if let systemWriter = systemWriter {
    startSystemAudio(systemWriter) { DispatchQueue.main.async { announceStart() } }
} else {
    announceStart()
}

dispatchMain()
