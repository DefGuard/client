import Foundation

// From swift/extension, compile this file with VPNExtension/FileLogger.swift using swiftc.
@main
struct FileLoggerRotation {
    static func main() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        let logger = FileLogger(containerURL: directory)
        let logs = directory.appendingPathComponent("Logs")
        let active = logs.appendingPathComponent("vpn-extension.log")
        let backup = logs.appendingPathComponent("vpn-extension.1.log")

        logger.log(level: .info, message: "before rotation")
        logger.flush()
        let original = try Data(contentsOf: active)
        precondition(String(decoding: original, as: UTF8.self).hasSuffix("[INFO] before rotation\n"))

        let limit: UInt64 = 5 * 1024 * 1024
        let file = try FileHandle(forWritingTo: active)
        try file.truncate(atOffset: limit)
        try file.close()

        logger.log(level: .info, message: "first after rotation")
        logger.log(level: .warning, message: "second after rotation")
        logger.flush()

        let rotated = try Data(contentsOf: backup)
        precondition(rotated.count == limit && rotated.starts(with: original))
        let lines = try String(contentsOf: active, encoding: .utf8).split(separator: "\n")
        precondition(lines.count == 2)
        precondition(lines[0].hasSuffix("[INFO] first after rotation"))
        precondition(lines[1].hasSuffix("[WARN] second after rotation"))
    }
}
