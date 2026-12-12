import { expect, type Page } from "@playwright/test";

export async function lanes(page: Page): Promise<{ steering: string[]; followUp: string[] }> {
	return page.evaluate(async () => {
		const response = await window.omp.rpc.getQueue();
		const data = response.data as { steering: { text: string }[]; followUp: { text: string }[] };
		return { steering: data.steering.map(item => item.text), followUp: data.followUp.map(item => item.text) };
	});
}

/** The fake omp holds the steer until the test advances it. Wait for receipt before advancing or reloading. */
export async function expectRunningSteer(page: Page, message: string): Promise<void> {
	await expect(page.locator(".omp-user-bubble").filter({ hasText: message })).toBeVisible();
	await expect.poll(async () => (await lanes(page)).steering).toContain(message);
	await expect(page.locator("[data-composer-queue]")).toHaveCount(0);
}
