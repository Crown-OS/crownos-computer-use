use super::{Browser, SourceError};
use serde_json::json;

const ACTIVATE: &str = r#"function() {
    if (!(this instanceof HTMLElement) || !this.isConnected ||
        !this.matches('button, a[href], summary, input[type="checkbox" i], input[type="radio" i]') ||
        !this.checkVisibility({visibilityProperty:true, opacityProperty:true}) ||
        this.matches(':disabled, [aria-disabled="true"]') ||
        this.closest('[inert]') || !this.getClientRects().length) return false;
    HTMLElement.prototype.click.call(this);
    return true;
}"#;

const INSERT: &str = r#"function(text) {
    const editable = () => this.isConnected && !this.closest('[inert]') &&
        this.checkVisibility({visibilityProperty:true, opacityProperty:true}) &&
        !this.matches(':disabled, [readonly], [aria-disabled="true"]') &&
        (this instanceof HTMLTextAreaElement || (this instanceof HTMLInputElement &&
            ['text','search','url','tel'].includes(this.type)));
    if (!editable()) return false;
    if (this.value !== '' || (this.maxLength >= 0 && text.length > this.maxLength)) return false;
    if (this instanceof HTMLInputElement && /[\r\n]/.test(text)) return false;
    const init = {bubbles:true, composed:true, inputType:'insertText', data:text};
    if (!this.dispatchEvent(new InputEvent('beforeinput', {...init, cancelable:true})) ||
        !editable() || this.value !== '') return false;
    this.setRangeText(text, 0, 0, 'end');
    this.dispatchEvent(new InputEvent('input', init));
    return this.value === text;
}"#;

impl Browser {
    /// Invoke the DOM control directly. Never interpolate a page label or user input into code.
    pub(super) async fn activate(&self, session: &str, node: u64) -> Result<(), SourceError> {
        self.call_node(
            session,
            node,
            ACTIVATE,
            json!([]),
            "No confirmed dispatch to a visible native control. Read the page before acting again.",
        )
        .await
    }

    /// Address the control itself. A focus handler can redirect keyboard input to a sibling.
    pub(super) async fn insert_into(
        &self,
        session: &str,
        node: u64,
        text: &str,
    ) -> Result<(), SourceError> {
        self.call_node(
            session,
            node,
            INSERT,
            json!([{"value":text}]),
            "Could not confirm insertion in this text control. Check its value before continuing.",
        )
        .await
    }

    async fn call_node(
        &self,
        session: &str,
        node: u64,
        function: &str,
        arguments: serde_json::Value,
        failure: &str,
    ) -> Result<(), SourceError> {
        let client = self.client();
        let object = client
            .send(
                "DOM.resolveNode",
                json!({"backendNodeId":node}),
                Some(session),
            )
            .await?;
        let id = object["object"]["objectId"]
            .as_str()
            .ok_or(SourceError::Gone)?;
        let result = client
            .send(
                "Runtime.callFunctionOn",
                json!({
                    "objectId":id,
                    "functionDeclaration":function,
                    "arguments":arguments,
                    "returnByValue":true
                }),
                Some(session),
            )
            .await;
        let _ = client
            .send(
                "Runtime.releaseObject",
                json!({"objectId":id}),
                Some(session),
            )
            .await;
        if result?["result"]["value"] != true {
            return Err(SourceError::Browser(failure.into()));
        }
        Ok(())
    }
}
