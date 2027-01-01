function fillPassword(url, field, password) {
	// This function runs in the isolated world of the exact node we inspected.
	// No focus or other page callback between the final checks and the write.
	if (window !== top || !isSecureContext || location.href !== url ||
		!(this instanceof HTMLInputElement) || this.ownerDocument !== document ||
		!this.isConnected || this.type !== "password" || this.name !== field ||
		this.matches(":disabled") || this.readOnly || this.value !== "" ||
		!this.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }) ||
		document.getElementsByName(field).length !== 1) return false;
	if (this.form && (this.form.method !== "post" || new URL(this.form.action).origin !== location.origin)) return false;
	this.value = password;
	this.dispatchEvent(new Event("input", { bubbles: true }));
	this.dispatchEvent(new Event("change", { bubbles: true }));
	return this.type === "password" && this.value === password;
}
