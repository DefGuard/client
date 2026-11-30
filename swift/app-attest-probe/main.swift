import CryptoKit
import DeviceCheck
import Foundation

let service = DCAppAttestService.shared
print("isSupported:", service.isSupported)

do {
    let keyId = try await service.generateKey()
    print("generateKey: ok")

    let hash = Data(SHA256.hash(data: Data("probe".utf8)))
    let attestation = try await service.attestKey(keyId, clientDataHash: hash)
    print("attestKey: ok")
    print(attestation.base64EncodedString())

    _ = try await service.generateAssertion(keyId, clientDataHash: hash)
    print("generateAssertion: ok")
} catch {
    print("failed:", error)
    exit(1)
}
