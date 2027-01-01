/** Holds the line that a link names in the middle of the window while the page is laid out. Lines off screen have a
 *  guessed height until they are drawn, so the first scroll can end beside the line. */
export function centred(node: HTMLElement) {
    let frame = 0, tries = 0, still = 0, top = NaN;
    const again = () => {
        node.scrollIntoView({ block: "center" });
        const now = node.getBoundingClientRect().top;
        still = Math.abs(now - top) < 1 ? still + 1 : 0;
        top = now;
        if (still < 3 && ++tries < 30) frame = requestAnimationFrame(again);
    };
    again();
    return () => cancelAnimationFrame(frame);
}
