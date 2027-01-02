(() => {
  const headings = [];
  // Only text nodes of rendered headings. Do not read form values, links,
  // attributes containing user data, page storage, or the address bar.
  const exclude = 'form,input,textarea,select,option,[contenteditable],[hidden],[aria-hidden="true"],script,style,template';
  for (const heading of document.querySelectorAll('h1,h2,h3,h4,h5,h6,[role="heading"]')) {
    if (headings.length >= 20) break;
    if (heading.closest(exclude) || !heading.checkVisibility({visibilityProperty:true,opacityProperty:true})) continue;
    const walker = document.createTreeWalker(heading, NodeFilter.SHOW_TEXT);
    let text = '';
    while (walker.nextNode() && text.length < 160) {
      const node = walker.currentNode;
      if (!node.parentElement.closest(exclude) && node.parentElement.checkVisibility({visibilityProperty:true,opacityProperty:true})) {
        text += node.data.slice(0,160);
      }
    }
    text = text.replace(/\s+/g,' ').trim().slice(0,160);
    if (text) headings.push(text);
  }
  return {origin:location.origin, title:document.title.slice(0,160), headings};
})()