export const imageReference = (number: number) => `[Image #${number}]`;

/** Remove one picture's references and close the gap, or remove all when no number is given. */
export function removePictureReferences(text: string, count: number, removed?: number): string {
	return mapPictureReferences(text, count, number => {
		if (removed === undefined || number === removed) return null;
		return number > removed ? number - 1 : number;
	});
}

/** Rewrite complete references to this message's own pictures, leaving the surrounding prose intact. */
export function mapPictureReferences(text: string, count: number, map: (number: number) => number | null): string {
	return text.replace(/\[Image #([1-9]\d*)\]( ?)/g, (token, digits, space) => {
		const number = Number(digits);
		if (number > count) return token;
		const next = map(number);
		return next === null ? "" : imageReference(next) + space;
	});
}
