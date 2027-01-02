import Foundation

struct CachedFolderSize: Codable {
    let bytes: UInt64
    let timestamp: TimeInterval

    static func decode(_ data: Data) -> [String: CachedFolderSize] {
        let decoder = JSONDecoder()
        if let saved = try? decoder.decode([String: CachedFolderSize].self, from: data) {
            return saved.filter { $0.value.timestamp.isFinite }
        }
        // A damaged entry should cost only that folder its remembered size.
        guard let entries = try? decoder.decode([String: Entry].self, from: data) else { return [:] }
        return entries.compactMapValues { $0.size }
    }

    private struct Entry: Decodable {
        let size: CachedFolderSize?

        init(from decoder: Decoder) throws {
            let value = try decoder.singleValueContainer()
            if let saved = try? value.decode(CachedFolderSize.self), saved.timestamp.isFinite {
                size = saved
                return
            }
            // Older versions wrote [bytes, timestamp] as two floating-point numbers.
            guard let pair = try? value.decode([Double].self), pair.count == 2,
                  pair[0].isFinite, pair[0] >= 0, pair[0] < Double(UInt64.max),
                  pair[1].isFinite, let bytes = UInt64(exactly: pair[0].rounded(.towardZero)) else {
                size = nil
                return
            }
            size = CachedFolderSize(bytes: bytes, timestamp: pair[1])
        }
    }
}
