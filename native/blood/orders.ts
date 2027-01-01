import { moveDevice, orderDevices } from "../../src/renderer/lib/device-order";
import { moveInOrder, reorderProjects, withLocalProjectOrder } from "../../src/renderer/lib/project-order";
import type { Compare } from "./verify";
export function verifyOrders(compare: Compare) {
	const ids = ["", "a", "한", "🚀"];
	const lists: string[][] = [[]];
	for (const a of ids) {
		lists.push([a]);
		for (const b of ids) {
			lists.push([a, b]);
			for (const c of ids) lists.push([a, b, c]);
		}
	}
	lists.push(
		["local", "host\n/a", "/a", "host\n/a"],
		["\n", "x\r", "a\nb\nc", "x\r\ny"],
		["0", "01", "__proto__", "a", "A"],
	);
	const candidates = lists.map(keys => ({ keys, targets: [...new Set([...keys, "missing"])] }));
	const drags = candidates.flatMap(({ keys, targets }) =>
		targets.flatMap(active => targets.map(over => ({ keys, active, over }))),
	);
	compare("order_drag", drags, ({ keys, active, over }) => reorderProjects(keys, active, over));
	const moves = candidates.flatMap(({ keys, targets }) =>
		targets.flatMap(id => [-100, -5, -3, -2, -1, 0, 1, 2, 3, 5, 100].map(delta => ({ keys, id, delta }))),
	);
	compare("order_move", moves, ({ keys, id, delta }) => moveInOrder(keys, id, delta));
	const projects = [...lists, ...lists.slice(1).map(keys => keys.map((key, i) => (i % 2 ? key : "host\n" + key)))];
	const replacements = projects.flatMap(stored => lists.map(local => ({ stored, local })));
	compare("order_local", replacements, ({ stored, local }) => withLocalProjectOrder(stored, local));
	const devices = lists.flatMap(present => lists.map(saved => ({ present, saved })));
	compare("order_devices", devices, ({ present, saved }) => orderDevices(present, saved));
	compare("order_device_move", moves, ({ keys, id, delta }) => moveDevice(keys, id, delta));
}
