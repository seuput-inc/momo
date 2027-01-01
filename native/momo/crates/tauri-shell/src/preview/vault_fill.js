function fillPassword(url, field, password, page = url) {
	// Run on the inspected object in its isolated world. Never focus, dispatch
	// events or submit. Even an input listener can initiate a login.
	if (!isSecureContext || location.href !== url || window.origin !== new URL(url).origin) return false;
	if (page === url) {
		if (window !== top) return false;
	} else if (
		window === top ||
		parent !== top ||
		location.ancestorOrigins.length !== 1 ||
		location.ancestorOrigins[0] !== new URL(page).origin
	) return false;
	if (
		!(this instanceof HTMLInputElement) ||
		this.ownerDocument !== document ||
		!this.isConnected ||
		this.type !== "password" ||
		this.name !== field ||
		this.matches(":disabled") ||
		this.readOnly ||
		this.value !== "" ||
		!this.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }) ||
		document.getElementsByName(field).length !== 1
	) return false;
	const rect = this.getBoundingClientRect();
	if (rect.width <= 0 || rect.height <= 0 ||
		document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2) !== this) return false;
	const form = this.form;
	if (form) {
		// Named controls can shadow form.action, method or elements.
		const read = name => Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, name).get.call(form);
		const action = new URL(read("action"));
		if (read("method") !== "post" || action.origin !== location.origin ||
			action.username || action.password || !["", "_self"].includes(read("target")) ||
			document.querySelector("base[target]")) return false;
		// form.elements excludes image submitters. Include external form controls too.
		for (const control of document.querySelectorAll("[formaction],[formmethod],[formtarget]")) {
			if (control.form === form) return false;
		}
	}
	this.value = password;
	return this.type === "password" && this.value === password;
}
