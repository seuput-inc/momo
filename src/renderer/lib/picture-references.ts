export const imageReference = (number: number) => `[Image #${number}]`;

/** Rewrite complete references to this message's own pictures, leaving the surrounding prose intact. */
export function mapPictureReferences(text: string, count: number, map: (number: number) => number | null): string {
	return text.replace(/\[Image #([1-9]\d*)\]( ?)/g, (token, digits, space) => {
		const number = Number(digits);
		if (number > count) return token;
		const next = map(number);
		return next === null ? "" : imageReference(next) + space;
	});
}
