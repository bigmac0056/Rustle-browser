"""Render only bundled classic/EVA assets, with navigation disabled, in the QA shell."""

from base64 import b64encode


def install(src):
    assets = src / "crates/rustle/assets"
    content = (assets / "content.html").read_text()
    css = content.split("<style>")[1].split("</style>")[0]
    css = (
        css.replace(":root", "#page")
        .replace("body", "#page")
        .replace("@@photo@@", "none")
        .replace("100vh", "100cqh")
    )
    body = content.split("<body ")[1].split("<script ")[0]
    body = (
        body.replace("@@initial@@", "eva")
        .replace("@@scene@@", (assets / "eva.svg").read_text())
        .replace(
            "@@rustle@@", b64encode((assets / "rustle-32.png").read_bytes()).decode()
        )
    )
    js = content.split('<script nonce="rustle-content">')[1].split("</script>")[0]
    # Drop the search/appearance navigation handlers entirely.
    js = (
        js[: js.index("  if (document.body.dataset.start")]
        + """
    };
    by('search-form').onsubmit=e=>e.preventDefault();
    let pageApi;
    """
        + js[js.index("window.rustleStartPage =") :]
    )
    js = (
        js.replace("a.href = href;", "a.setAttribute('role','link');")
        .replace("window.rustleStartPage", "pageApi")
        .replace("document.getElementById", "root.getElementById")
        .replace("document.body", "page")
        .replace("document.documentElement", "page")
        .replace("document.activeElement", "root.activeElement")
    )
    assert "location" not in js and "a.href" not in js and "<script" not in body
    tpl = f'<template id="qa-theme"><style>{css}</style><div id="page" {body}</div></template>'
    mount = (
        """
    'use strict';
    window.qaMount=(host,active,ids)=>{
      if(!host.shadowRoot){
        const root=host.attachShadow({mode:'open'});
        root.append(document.getElementById('qa-theme').content.cloneNode(true));
        const page=root.getElementById('page');
        """
        + js
        + """
        const drafts=new Map(),field=by('search-input');
        let last=null;
        host.restore=(id,live)=>{
          if(last===id)return;
          if(last!==null)drafts.set(last,field.value);
          for(const key of drafts.keys())if(!live.includes(key))drafts.delete(key);
          field.value=drafts.get(id)||'';
          last=id;
        };
      }
      host.restore(active,ids);
    };
    """
    )
    shell = assets / "shell.html"
    marker = '<script nonce="rustle-shell">'
    assert shell.read_text().count(marker) == 1
    shell.write_text(shell.read_text().replace(marker, tpl + marker + mount))
    app = src / "crates/rustle/src/app.rs"
    text = app.read_text()
    first = text.index("start=document.createElement('button');")
    end = text.index("        } else {", first)
    text = (
        text[:first]
        + """start=document.createElement('div');
                start.id='qa-blank';
                document.body.append(start);
              }}
              start.style.cssText=document.getElementById('library').style.cssText;
              start.style.cssText+=';contain:paint;overflow:auto;container-type:size';
              window.qaMount(start,{},{});
            }})()"#,json!(rect(l.shell)),json!(rect(page)),self.active,json!(self.tabs.iter().map(|t|t.id).collect::<Vec<_>>())))?;
"""
        + text[end:]
    )
    # Retain the one host while a normal page is selected, including drafts.
    text = text.replace(
        "document.getElementById('qa-blank').remove();",
        "document.getElementById('qa-blank').style.display='none';",
    )
    app.write_text(text)
