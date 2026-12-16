/**
 * JSZip.loadAsync also visits the local file headers and merges duplicate names.
 * The Files viewer needs the directory alone, including every record, with no
 * member data reads. Keep the pinned JSZip reader's untyped API isolated here.
 */
// @ts-expect-error JSZip only declares types for the public package entry.
import ZipEntries from "jszip/lib/zipEntries.js";

interface CentralEntry {
	fileName: Uint8Array;
	fileNameStr: string;
	dir: boolean;
	compressedSize: number;
	uncompressedSize: number;
	extraFields: Record<number, { value: Uint8Array }>;
	handleUTF8(): void;
	processAttributes(): void;
}

interface Directory {
	prepareReader(data: Uint8Array): void;
	readEndOfCentral(): void;
	readCentralDir(): void;
	reader: { zero: number };
	centralDirOffset: number;
	centralDirSize: number;
	centralDirRecords: number;
	files: CentralEntry[];
}

interface ArchiveEntry {
	path: string;
	directory: boolean;
	original: number;
	packed: number;
}

const HEADER_BYTES = 46;
const MAX_DIRECTORY_BYTES = 8 * 1024 * 1024;
const MAX_ENTRIES = 50_000;
const MAX_PATH = 4096;

/** JSZip's central reader keeps allocating records until the first non-header,
 * regardless of the declared count. Verify the walk before letting it do so. */
function recordOffsets(view: DataView, count: number): number[] {
	if (count < 0 || count > MAX_ENTRIES || view.byteLength > MAX_DIRECTORY_BYTES) {
		throw new RangeError("ZIP directory exceeds the preview limit");
	}
	const offsets: number[] = [];
	let offset = 0;
	while (offset < view.byteLength && view.getUint32(offset, true) === 0x02014b50) {
		const length = view.getUint16(offset + 28, true);
		if (offsets.length === count || length > MAX_PATH) throw new Error("Invalid ZIP directory entry");
		offsets.push(offset);
		offset += HEADER_BYTES + length + view.getUint16(offset + 30, true) + view.getUint16(offset + 32, true);
	}
	if (offset > view.byteLength || offsets.length !== count) throw new Error("Incomplete ZIP directory");
	return offsets;
}

export function readArchive(data: Uint8Array) {
	const decoder = new TextDecoder();
	const zip: Directory = new ZipEntries({ decodeFileName: (bytes: Uint8Array) => decoder.decode(bytes) });
	zip.prepareReader(data);
	zip.readEndOfCentral();
	const start = zip.reader.zero + zip.centralDirOffset;
	if (start < 0 || start + zip.centralDirSize > data.length) throw new Error("Invalid ZIP directory bounds");
	const view = new DataView(data.buffer, data.byteOffset + start, zip.centralDirSize);
	const offsets = recordOffsets(view, zip.centralDirRecords);
	zip.readCentralDir();
	if (zip.files.length !== zip.centralDirRecords) throw new Error("Incomplete ZIP directory");

	let original = 0;
	let packed = 0;
	const entries: ArchiveEntry[] = [];
	for (const [index, file] of zip.files.entries()) {
		// JSZip skips the central name in favour of the local header's. Supply
		// the central bytes here so its Unicode Path extra field still works.
		const offset = offsets[index];
		const length = view.getUint16(offset + 28, true);
		const from = start + offset + HEADER_BYTES;
		file.fileName = data.subarray(from, from + length);
		file.handleUTF8();
		file.processAttributes();

		// JSZip reads integers with signed 32-bit shifts. An uncompressed
		// member can exceed that range even in a small ZIP64 archive.
		let size = file.uncompressedSize >>> 0;
		if (view.getUint32(offset + 24, true) === 0xffffffff) {
			const extra = file.extraFields[1]?.value;
			if (!extra) throw new Error("Missing ZIP64 size");
			size = Number(new DataView(extra.buffer, extra.byteOffset, extra.byteLength).getBigUint64(0, true));
		}
		original += size;
		packed += file.compressedSize;
		if (file.fileNameStr.length > MAX_PATH || !Number.isSafeInteger(original) || file.compressedSize < 0) {
			throw new RangeError("ZIP entry exceeds the preview limit");
		}
		entries.push({ path: file.fileNameStr, directory: file.dir, original: size, packed: file.compressedSize });
	}
	return { entries, original, packed };
}
