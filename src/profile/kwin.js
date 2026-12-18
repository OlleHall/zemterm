// Only touch windows tagged by this Zemterm instance, even if other terminals
// have identical tab names. MaximizeArea excludes panels and includes borders.
function layout() {
    const windows = workspace.windowList().filter(w => w.pid === request.pid && w.normalWindow);
    const targets = request.windows.map((_, i) =>
        windows.find(w => w.caption === "zemterm-layout-" + request.pid + "-" + i));
    if (targets.some(w => !w)) return null;

    let pending = false;
    const frames = targets.map((w, i) => {
        if (request.place) {
            const saved = request.windows[i];
            const screen = workspace.screens.find(s => s.name === saved.screen) || workspace.activeScreen;
            const a = workspace.clientArea(KWin.MaximizeArea, screen, workspace.currentDesktop);
            const [x, y, width, height] = saved.rect;
            const left = Math.round(x * a.width);
            const top = Math.round(y * a.height);
            const target = {
                x: a.x + left, y: a.y + top,
                width: Math.round((x + width) * a.width) - left,
                height: Math.round((y + height) * a.height) - top
            };
            const old = w.frameGeometry;
            if (Object.keys(target).some(k => Math.abs(old[k] - target[k]) > 1)) {
                w.frameGeometry = target;
                pending = true;
            }
            return null;
        }
        if (w.minimized || (w.desktops.length && !w.desktops.includes(workspace.currentDesktop))) return null;
        const a = workspace.clientArea(KWin.MaximizeArea, w);
        const r = w.frameGeometry;
        return {screen: w.output.name, rect: [
            (r.x - a.x) / a.width, (r.y - a.y) / a.height, r.width / a.width, r.height / a.height
        ]};
    });
    return pending ? null : frames;
}

let message;
try {
    message = JSON.stringify(layout());
} catch (e) {
    message = JSON.stringify(String(e));
}
callDBus(request.address, "/layout", "org.zemterm.Layout", "done", message);
