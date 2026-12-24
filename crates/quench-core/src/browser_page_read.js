// The whole wait is bound to one execution context, not a retry of navigation.
// It can never start reading a different tab/document if the user switches pages.
async (gate, selector, needle, limit, waitMs) => {
    if (!['http:', 'https:'].includes(location.protocol))
        return JSON.stringify({found:false, state:'unsupported_document', error:'No active HTTP(S) document.'});
    const until = performance.now() + waitMs;
    const read = () => {
        const state = gate();
        if (state) return {found:false, state, url:location.origin + location.pathname,
            error:'Do not retry or use another control path. Leave verification or sign-in to the user. After the user confirms completion, read this tab again; the requested facts are unverified.'};
        const el = selector ? document.querySelector(selector) : document.body;
        const visible = el && el.getClientRects().length > 0 && getComputedStyle(el).visibility === 'visible';
        const text = visible ? (el.innerText || '').trim() : '';
        const pending = document.readyState === 'loading' || !text ||
            /^(?:loading|please wait|正在加载|加载中)[\s.…!！]*$/i.test(text) ||
            Boolean(needle && !text.toLowerCase().includes(needle.toLowerCase()));
        let start = 0;
        if (needle) {
            const i = text.toLowerCase().indexOf(needle.toLowerCase());
            if (i >= limit) start = Math.max(0, i - Math.floor(limit / 3));
        }
        return {title:document.title, url:location.href, found:!pending,
            state:pending?'not_yet_rendered':'visible_text', text:text.slice(start,start+limit),
            truncated:start>0 || text.length>start+limit};
    };
    let result = read();
    while (!result.found && result.state === 'not_yet_rendered' && performance.now() < until) {
        await new Promise(resolve => setTimeout(resolve, Math.min(180, Math.max(1,until-performance.now()))));
        result = read();
    }
    if (result.state === 'not_yet_rendered')
        result.error='The requested visible content was not found within the wait budget. Do not infer missing prices or features.';
    return JSON.stringify(result);
}
