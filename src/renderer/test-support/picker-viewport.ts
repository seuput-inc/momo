/** linkedom has no layout. Give picker tests a 420px viewport with rows of the supplied height. */
export function installPickerViewport(prototype: object, rowHeight: number) {
	Object.defineProperties(prototype, {
		offsetWidth: { configurable: true, value: 400 },
		offsetHeight: {
			configurable: true,
			get(this: HTMLElement) {
				return this.hasAttribute("data-index") ? rowHeight : 420;
			},
		},
		offsetTop: { configurable: true, value: 0 },
		scrollTop: { configurable: true, writable: true, value: 0 },
	});
}
