(() => {
  // A read-only sample in the selected document. No text, URLs, form values,
  // CSS selectors or page-provided strings leave the document. No focus or scroll.
  const html = document.documentElement, root = document.scrollingElement || html;
  const w = html.clientWidth || innerWidth, h = html.clientHeight || innerHeight;
  const selector = 'button,a[href],input,textarea,select,summary,[contenteditable="true"],' +
    '[role="button"],[role="link"],[role="tab"],[role="checkbox"],[role="switch"],[role="combobox"],[role="radio"]';
  const style = new WeakMap(), box = new WeakMap();
  function css(e) {
    if (!style.has(e)) style.set(e, getComputedStyle(e));
    return style.get(e);
  }
  function rect(e) {
    if (!box.has(e)) box.set(e, e.getBoundingClientRect());
    return box.get(e);
  }
  function kind(e) {
    return !e ? 'none' : /^(a|button|textarea|input|label|select|summary|form|article|fieldset)$/.test(e.localName)
      ? e.localName : e.matches(selector) ? 'control' : 'other';
  }
  // Estimate the set of possible center positions after normal user scrolling.
  // Hidden ancestors can be scrolled programmatically (including by automation).
  // Count that offset back out. Moving the document cannot unclip their contents.
  function axis(range, overflow, start, size, offset, extent, rtl) {
    if (overflow === 'visible') return true;
    const max = /^(auto|scroll|overlay)$/.test(overflow) ? Math.max(0, extent - size) : 0;
    range[0] = Math.max(start, range[0] + offset - (rtl ? 0 : max));
    range[1] = Math.min(start + size, range[1] + offset + (rtl ? max : 0));
    return range[0] <= range[1] + 1;
  }
  const doc = css(html), body = document.body;
  const propagate = body && doc.overflowX === 'visible' && doc.overflowY === 'visible';
  const view = propagate ? css(body) : doc;
  const overflow = v => v === 'visible' ? 'auto' : v;
  const result = {v:1, viewport:[w,h], checked:0, hit:0, deferred:0, blocked:0,
                  warnings:0, partial:false, issues:[]};
  const seen = new Map(), examples = [];
  function record(reason, e, i, r, by, pixels = 0) {
    const count = (seen.get(reason) || 0) + 1;
    seen.set(reason, count);
    if (count > 3) return;
    examples.push({reason, n:i, target:kind(e), by:kind(by),
      box:[r.left,r.top,r.width,r.height].map(Math.round), px:Math.round(pixels)});
  }
  // Native modals and visible ARIA modal dialogs intentionally obscure the
  // background. Attribute a click to a background control again on close.
  const native = typeof CSS !== 'undefined' && CSS.supports('selector(:modal)')
    ? [...document.querySelectorAll('dialog:modal')] : [];
  const modals = native.length ? native :
    [...document.querySelectorAll('[aria-modal="true"]:is([role="dialog"],[role="alertdialog"])')]
      .filter(el => !el.closest('[inert],[hidden],[aria-hidden="true"]') &&
        el.getClientRects().length && el.checkVisibility?.({visibilityProperty:true}) !== false);
  const scope = modals[modals.length-1] || document;
  if (modals.length > 1 || (modals.length && !native.length)) result.partial = true;
  const nodes = scope.querySelectorAll(selector);
  for (let i=0; i<nodes.length; i++) {
    if (i >= 768 || result.checked >= 256) { result.partial = true; break; }
    const e = nodes[i];
    if (e.matches(':disabled,[aria-disabled="true"],input[type="hidden"]') ||
        e.closest('[inert],[hidden],[aria-hidden="true"]')) continue;
    if (e.checkVisibility?.() === false ||
        (!e.checkVisibility && e.closest('details:not([open])') && !e.closest('summary'))) continue;
    const r = rect(e);
    if (r.width < 3 || r.height < 3 || css(e).visibility !== 'visible') continue;
    const x = r.left + r.width / 2, y = r.top + r.height / 2;
    const rx = [x,x], ry = [y,y];
    let outside = x<0 || y<0 || x>=w || y>=h;
    let crop = 0;
    let clip = null, skip = false, fixed = false, depth = 0;
    for (let p=e; p; p=p.parentElement) {
      if (++depth>64) { result.partial = skip = true; break; }
      const s = css(p);
      if (s.opacity === '0' || s.contentVisibility === 'hidden') { skip = true; break; }
      if (!fixed && p!==e && p!==root && p!==html && !(propagate && p===body) &&
          s.display !== 'contents' && s.display !== 'inline' &&
          (s.overflowX !== 'visible' || s.overflowY !== 'visible')) {
        const b = rect(p), l = b.left + p.clientLeft, t = b.top + p.clientTop;
        const cw = p.clientWidth, ch = p.clientHeight;
        // A scroller inside a clipped shell may expose the rest of the
        // button. Only flag trimming that cannot be cleared with the wheel.
        if (/^(hidden|clip)$/.test(s.overflowX)) crop = Math.max(crop,
          l-rx[1]-p.scrollLeft+r.width/2,rx[0]+p.scrollLeft+r.width/2-l-cw,r.width-cw);
        if (/^(hidden|clip)$/.test(s.overflowY)) crop = Math.max(crop,
          t-ry[1]-p.scrollTop+r.height/2,ry[0]+p.scrollTop+r.height/2-t-ch,r.height-ch);
        if (s.overflowX !== 'visible' && (x<l || x>=l+cw) ||
            s.overflowY !== 'visible' && (y<t || y>=t+ch)) outside = true;
        if (!axis(rx,s.overflowX,l,cw,p.scrollLeft,p.scrollWidth,s.direction==='rtl') ||
            !axis(ry,s.overflowY,t,ch,p.scrollTop,p.scrollHeight,false)) clip ??= p;
      }
      if (s.position === 'fixed') fixed = true;
    }
    if (skip) continue;
    if (!fixed && (!axis(rx,overflow(view.overflowX),0,w,root.scrollLeft,root.scrollWidth,doc.direction==='rtl') ||
                   !axis(ry,overflow(view.overflowY),0,h,root.scrollTop,root.scrollHeight,false))) clip ??= root;
    result.checked++;
    const group = e.closest('article,fieldset,[role="group"],[role="listitem"]');
    if (group && group!==e && css(group).display!=='contents') {
      const g = rect(group);
      const spill = Math.max(g.left-r.left,r.right-g.right,g.top-r.top,r.bottom-g.bottom);
      if (spill>4 && g.width>0 && g.height>0 && css(group).overflow==='visible') {
        result.warnings++;
        record('outside-group',e,i,r,group,spill);
      }
    }
    // A fixed drawer can have its own wheel scroller. Intersect the range of
    // reachable centers with the viewport, not just the current rectangle.
    if (clip || (fixed && (rx[1]<0 || ry[1]<0 || rx[0]>=w || ry[0]>=h))) {
      result.blocked++;
      record('clipped',e,i,r,clip);
    } else if (outside) {
      // A reachable off-screen point still needs a real wheel and a new hit test.
      result.deferred++;
    } else {
      const hit = document.elementFromPoint(x,y);
      const label = hit?.closest('label');
      const receiver = hit?.closest(selector);
      if (e.contains(hit) && (!receiver || receiver===e) || (label && label.control===e && !receiver)) {
        result.hit++;
        // Ellipses and trimming may be intentional. Flag for inspection, not as misclicks.
        if (e.matches('button,[role="button"],[role="tab"]') && e.clientWidth>0) {
          crop = Math.max(crop, e.scrollWidth-e.clientWidth, e.scrollHeight-e.clientHeight);
        }
        if (crop>4) {
          result.warnings++;
          record('cropped',e,i,r,null,crop);
        }
      } else {
        const other = receiver || label?.control;
        result.blocked++;
        record(other && other!==e ? 'wrong-control' : 'covered',e,i,r,other||hit);
      }
    }
  }
  const order = ['wrong-control','covered','clipped','outside-group','cropped'];
  // One sample per failure type first, even on a form with hundreds of clipped buttons.
  examples.sort((a,b)=>order.indexOf(a.reason)-order.indexOf(b.reason));
  const types = new Set();
  for (const e of examples) if (!types.has(e.reason)) {
    types.add(e.reason);
    result.issues.push(e);
  }
  for (const e of examples) if (!result.issues.includes(e) && result.issues.length<8) result.issues.push(e);
  result.partial ||= result.checked===0 || !!scope.querySelector('iframe,canvas');
  return result;
})()
