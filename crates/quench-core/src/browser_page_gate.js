// Returns a terminal reason for this document, never an action to solve a challenge.
// Do not inspect cross-origin frame content, cookies, storage or form values.
() => {
    const nav = performance.getEntriesByType('navigation')[0];
    const status = nav?.responseStatus || 0;
    if (status === 429) return 'rate_limited';
    if (status === 401 || status === 407) return 'authentication_required';
    if (status === 403) return 'access_denied';
    if (status >= 400) return 'http_error';
    const visible = el => el && el.getBoundingClientRect().height > 0 &&
        el.getBoundingClientRect().width > 0 && getComputedStyle(el).visibility === 'visible';
    if (Array.from(document.querySelectorAll('iframe[src*="challenges.cloudflare.com"],iframe[src*="recaptcha"][src*="anchor"],iframe[src*="hcaptcha.com"],.cf-turnstile,.g-recaptcha,.h-captcha')).some(visible))
        return 'human_verification_required';
    const title = document.title.trim();
    const heading = document.querySelector('h1, [role=heading]');
    const headline = (visible(heading) ? heading.innerText : '').trim();
    const lead = (document.body?.innerText || '').trim().slice(0, 720);
    const verification = /verify (?:that )?you(?: are|'re) (?:a )?human|verifying (?:that )?you are human|checking your browser|performing security verification|验证您是真人|验证您是否是人类|正在进行安全验证|请完成人机验证|请完成安全验证/i;
    if (verification.test(title) || verification.test(headline) ||
        ((/^(?:just a moment|please wait|checking|security verification|请稍候|请稍等|安全验证)/i.test(title) ||
          /cloudflare|turnstile|ray id/i.test(lead)) && verification.test(lead)))
        return 'human_verification_required';
    if (/^(?:sign in|log in|登录|登入)(?:\s*[|–—-].*)?$/i.test(title) &&
        Array.from(document.querySelectorAll('input[type=password]')).some(visible))
        return 'authentication_required';
    return '';
}
