import Foundation
import VideoToolbox

/// The picture of an AVI file. Quick Look has none for most of them: macOS decodes the MPEG-4 video that DivX,
/// Xvid and FFmpeg write into an AVI, but opens an AVI only when it holds Motion JPEG. So the first whole
/// picture is taken out of the file here and handed to the system's own decoder.
/// (AVIs with H.264, MPEG-2 or the older DivX 3 still get no picture.)
enum AviPicture {
    /// A picture of the film at `path`, `side` pixels at its longer side at most; nil when it is not such an AVI.
    /// Reads the file: not for the main thread.
    static func first(of path: String, side: Int) -> CGImage? {
        guard (path as NSString).pathExtension.lowercased() == "avi", !FileListController.isOnlineOnly(path), // issue 7622
              let file = FileHandle(forReadingAtPath: path) else { return nil }
        defer { try? file.close() }
        func read(_ at: UInt64, _ n: Int) -> [UInt8]? {
            guard (try? file.seek(toOffset: at)) != nil, let d = try? file.read(upToCount: n), d.count == n else { return nil }
            return [UInt8](d)
        }
        func number(_ b: [UInt8], _ at: Int) -> Int { (0..<4).reduce(0) { $0 | Int(b[at + $1]) << (8 * $1) } }
        func name(_ b: [UInt8], _ at: Int = 0) -> String { String(decoding: b[at..<at + 4], as: UTF8.self) }
        guard let riff = read(0, 12), name(riff) == "RIFF", name(riff, 8) == "AVI " else { return nil }

        var at: UInt64 = 12, stream = -1, video = -1, width = 0, height = 0, rate = 25.0
        var opening: [UInt8]?, best: [UInt8]?, frames = 0.0
        // Lists are gone into, every other chunk is stepped over. (The count ends the walk in a file that is no film.)
        walk: for _ in 0..<20_000 {
            guard let head = read(at, 8) else { break }
            let id = name(head), size = number(head, 4)
            switch id {
            case "LIST", "RIFF":
                at += 12
                continue
            case "strh":
                stream += 1
                if video < 0, let h = read(at + 8, 28), name(h) == "vids" {
                    video = stream
                    if number(h, 20) > 0 { rate = Double(number(h, 24)) / Double(number(h, 20)) }
                }
            case "strf" where stream == video && width == 0:
                guard let h = read(at + 8, 20) else { break walk }
                width = number(h, 4)
                height = number(h, 8)
            case String(format: "%02ddc", max(video, 0)), String(format: "%02ddb", max(video, 0)):
                frames += 1
                // the first whole picture from a second in (many films start black), else the last one before it
                if size > 0, size < 32 << 20, let data = read(at + 8, size) {
                    if opening == nil {
                        guard codes(data).contains(where: { $0.code == 0xB6 }) else { break walk } // not MPEG-4
                        opening = data
                    }
                    if let whole = wholePicture(data) { best = whole }
                }
                if best != nil && frames >= rate || frames >= rate * 12 { break walk }
            default: break
            }
            at += 8 + UInt64(size + size % 2) // (a chunk starts on an even byte)
        }
        guard let opening, let best, 1...16384 ~= width, 1...16384 ~= height, let first = codes(opening).first(where: { $0.code == 0xB6 }) else { return nil }
        let header = Array(opening[..<first.at]), scale = min(1, Double(side) / Double(max(width, height)))
        return decode(best, header: simpleHeader(header) ?? header, width: width, height: height,
                      to: (max(2, Int(Double(width) * scale)), max(2, Int(Double(height) * scale))))
    }

    /// MPEG-4's start codes: 00 00 01 and what comes after it (B6: a picture, 20–2F: the header of the video).
    private static func codes(_ b: [UInt8]) -> [(code: UInt8, at: Int)] {
        var out: [(code: UInt8, at: Int)] = [], i = 0
        while i + 3 < b.count {
            if b[i] == 0, b[i + 1] == 0, b[i + 2] == 1 {
                out.append((b[i + 3], i))
                i += 4
            } else {
                i += 1
            }
        }
        return out
    }

    /// The picture in a chunk, when it is a whole one and not the changes since the one before it. DivX puts a second
    /// picture behind it in the same chunk, which is left out.
    private static func wholePicture(_ b: [UInt8]) -> [UInt8]? {
        let pictures = codes(b).filter { $0.code == 0xB6 }
        guard let p = pictures.first, p.at + 4 < b.count, b[p.at + 4] >> 6 == 0 else { return nil }
        return Array(b[p.at..<(pictures.dropFirst().first?.at ?? b.count)])
    }

    private static func decode(_ picture: [UInt8], header: [UInt8], width: Int, height: Int, to size: (Int, Int)) -> CGImage? {
        // the header goes to the decoder as an MP4 file holds it (an "esds" atom)
        func part(_ tag: UInt8, _ b: [UInt8]) -> [UInt8] { [tag] + [21, 14, 7].map { UInt8(b.count >> $0 & 127) | 128 } + [UInt8(b.count & 127)] + b }
        let esds = [0, 0, 0, 0] + part(3, [0, 1, 0] + part(4, [0x20, 0x11] + [UInt8](repeating: 0, count: 11) + part(5, header)) + part(6, [2]))
        var format: CMFormatDescription?, session: VTDecompressionSession?, block: CMBlockBuffer?, sample: CMSampleBuffer?
        nonisolated(unsafe) var image: CGImage?
        CMVideoFormatDescriptionCreate(allocator: nil, codecType: kCMVideoCodecType_MPEG4Video, width: Int32(width), height: Int32(height),
                                       extensions: [kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: ["esds": Data(esds)]] as CFDictionary, formatDescriptionOut: &format)
        guard let format else { return nil }
        VTDecompressionSessionCreate(allocator: nil, formatDescription: format, decoderSpecification: nil,
                                     imageBufferAttributes: [kCVPixelBufferWidthKey: size.0, kCVPixelBufferHeightKey: size.1] as CFDictionary, outputCallback: nil, decompressionSessionOut: &session)
        guard let session else { return nil }
        defer { VTDecompressionSessionInvalidate(session) }
        CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: picture.count, blockAllocator: nil, customBlockSource: nil,
                                           offsetToData: 0, dataLength: picture.count, flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block)
        guard let block, CMBlockBufferReplaceDataBytes(with: picture, blockBuffer: block, offsetIntoDestination: 0, dataLength: picture.count) == noErr else { return nil }
        CMSampleBufferCreateReady(allocator: nil, dataBuffer: block, formatDescription: format, sampleCount: 1, sampleTimingEntryCount: 0, sampleTimingArray: nil,
                                  sampleSizeEntryCount: 1, sampleSizeArray: [picture.count], sampleBufferOut: &sample)
        guard let sample else { return nil }
        // (without the asynchronous flag the answer is here before the call returns)
        VTDecompressionSessionDecodeFrame(session, sampleBuffer: sample, flags: [], infoFlagsOut: nil) { _, _, buffer, _, _ in
            if let buffer { VTCreateCGImageFromCVPixelBuffer(buffer, options: nil, imageOut: &image) }
        }
        return image
    }

    /// The header of an "advanced simple" film (most Xvid ones: with B-frames or quarter pixels) written as a "simple"
    /// one, the only kind the system's decoder takes. A whole picture is the same in both. Nil: simple already, or
    /// with something only the advanced kind has. (ISO/IEC 14496-2, 6.2.3 Video Object Layer)
    private static func simpleHeader(_ b: [UInt8]) -> [UInt8]? {
        guard let start = codes(b).first(where: { 0x20...0x2F ~= $0.code }) else { return nil }
        var at = (start.at + 4) * 8, bits: [Int] = []
        func get(_ n: Int) -> Int {
            (0..<n).reduce(0) { v, _ in
                defer { at += 1 }
                return v << 1 | (at / 8 < b.count ? Int(b[at / 8] >> (7 - at % 8)) & 1 : 0)
            }
        }
        func put(_ v: Int, _ n: Int) { bits += (0..<n).reversed().map { v >> $0 & 1 } }
        _ = get(1)
        guard get(8) != 1 else { return nil }
        var version = 1
        if get(1) == 1 { version = get(4); _ = get(3) }
        let aspect = get(4), ownAspect = aspect == 15 ? get(16) : 0
        if get(1) == 1 { _ = get(3); if get(1) == 1 { _ = get(79) } }
        guard get(2) == 0 else { return nil } // a rectangular picture
        _ = get(1)
        let ticks = get(16)
        _ = get(1)
        if get(1) == 1 { _ = get(max(1, Int.bitWidth - max(ticks - 1, 0).leadingZeroBitCount)) }
        _ = get(1)
        let width = get(13)
        _ = get(1)
        let height = get(13)
        _ = get(1)
        // not interlaced, no sprites (global motion), 8 bits, H.263's quantization
        guard get(1) == 0, case _ = get(1), get(version == 1 ? 1 : 2) == 0, get(1) == 0, get(1) == 0 else { return nil }
        if version != 1 { _ = get(1) }
        guard get(1) == 1 else { return nil }
        let noMarkers = get(1)
        guard get(1) == 0 else { return nil }

        put(0, 1); put(1, 8); put(1, 1); put(1, 4); put(1, 3) // simple, version 1
        put(aspect, 4)
        if aspect == 15 { put(ownAspect, 16) }
        put(1, 1); put(1, 2); put(1, 1); put(0, 1)            // 4:2:0, no B-frames
        put(0, 2); put(1, 1); put(ticks, 16); put(1, 1); put(0, 1)
        put(1, 1); put(width, 13); put(1, 1); put(height, 13); put(1, 1)
        put(0, 1); put(1, 1); put(0, 1); put(0, 1); put(0, 1)
        put(1, 1); put(noMarkers, 1); put(0, 1); put(0, 1)
        put(0, 1)                                             // the end: a 0, then 1s to the next whole byte
        while bits.count % 8 != 0 { put(1, 1) }
        return [0, 0, 1, 0xB0, 1, 0, 0, 1, 0xB5, 0x89, 0x13, 0, 0, 1, 0, 0, 0, 1, 0x20]
            + stride(from: 0, to: bits.count, by: 8).map { i in UInt8(bits[i..<i + 8].reduce(0) { $0 << 1 | $1 }) }
    }
}
