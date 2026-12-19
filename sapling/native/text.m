#import "sapling_internal.h"
#import "theme.h"

#import <objc/runtime.h>

static const void *const kSearchDelegateKey = (const void *)&kSearchDelegateKey;
static const void *const kFieldDelegateKey = (const void *)&kFieldDelegateKey;

@interface SaplingSearchTextField : NSTextField
@end

@implementation SaplingSearchTextField
- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLHandlePerformKeyEquivalent(self, event);
}
@end

@interface SaplingTextField : NSTextField
@end

@implementation SaplingTextField
- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLHandlePerformKeyEquivalent(self, event);
}
@end

@interface SaplingSearchDelegate : NSObject <NSTextFieldDelegate>
@property(nonatomic, assign) uint64_t changeHandler;
@property(nonatomic, assign) uint64_t commandHandler;
@end

@implementation SaplingSearchDelegate
- (void)controlTextDidChange:(NSNotification *)obj {
  NSTextField *field = obj.object;
  if (self.changeHandler != 0 && [field isKindOfClass:[NSTextField class]]) {
    const char *utf8 = field.stringValue.UTF8String;
    SPLPostEvent(self.changeHandler, utf8 != NULL ? utf8 : "");
  }
}

- (BOOL)control:(NSControl *)control textView:(NSTextView *)textView doCommandBySelector:(SEL)sel {
  (void)textView;
  if (self.commandHandler == 0) {
    return NO;
  }
  if (sel == @selector(deleteBackward:) && ((NSTextField *)control).stringValue.length == 0) {
    SPLPostEvent(self.commandHandler, "backspace_empty");
    return YES;
  }
  if (sel == @selector(moveUp:)) {
    SPLPostEvent(self.commandHandler, "up");
    return YES;
  }
  if (sel == @selector(moveDown:)) {
    SPLPostEvent(self.commandHandler, "down");
    return YES;
  }
  if (sel == @selector(insertNewline:)) {
    NSEventModifierFlags flags = NSApp.currentEvent != nil ? NSApp.currentEvent.modifierFlags : 0;
    SPLPostEvent(self.commandHandler,
                 (flags & NSEventModifierFlagCommand) != 0 ? "cmd_enter" : "enter");
    return YES;
  }
  if (sel == @selector(cancelOperation:)) {
    SPLPostEvent(self.commandHandler, "escape");
    return YES;
  }
  if (sel == @selector(insertTab:)) {
    SPLPostEvent(self.commandHandler, "tab");
    return YES;
  }
  if (sel == @selector(insertBacktab:)) {
    SPLPostEvent(self.commandHandler, "shift_tab");
    return YES;
  }
  return NO;
}
@end

@interface SaplingFieldDelegate : NSObject <NSTextFieldDelegate>
@property(nonatomic, assign) uint64_t changeHandler;
@property(nonatomic, assign) uint64_t commitHandler;
@end

@implementation SaplingFieldDelegate
- (void)controlTextDidChange:(NSNotification *)obj {
  NSTextField *field = obj.object;
  if (self.changeHandler != 0 && [field isKindOfClass:[NSTextField class]]) {
    const char *utf8 = field.stringValue.UTF8String;
    SPLPostEvent(self.changeHandler, utf8 != NULL ? utf8 : "");
  }
}

- (BOOL)control:(NSControl *)control textView:(NSTextView *)textView doCommandBySelector:(SEL)sel {
  (void)textView;
  if (sel == @selector(insertNewline:) && self.commitHandler != 0) {
    NSTextField *field = (NSTextField *)control;
    const char *utf8 = field.stringValue.UTF8String;
    SPLPostEvent(self.commitHandler, utf8 != NULL ? utf8 : "");
    return YES;
  }
  return NO;
}
@end

int64_t SPLTextCreate(const char *text, int32_t fontStyle, double sizePt, int32_t colorRole,
                      int32_t maxLines) {
  NSTextField *label = [NSTextField labelWithString:SPLStringFromUTF8(text)];
  label.translatesAutoresizingMaskIntoConstraints = NO;
  label.font = SPLResolveFont(fontStyle, sizePt);
  label.textColor = SPLResolveColor(colorRole);
  label.maximumNumberOfLines = maxLines;
  if (maxLines == 1) {
    label.usesSingleLineMode = YES;
    label.lineBreakMode = NSLineBreakByTruncatingTail;
  } else {
    label.usesSingleLineMode = NO;
    label.lineBreakMode = NSLineBreakByWordWrapping;
  }
  [label setContentCompressionResistancePriority:490
                                  forOrientation:NSLayoutConstraintOrientationHorizontal];
  return SPLPutHandle(label);
}

void SPLTextSetString(int64_t handle, const char *text) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSTextField class]]) {
    return;
  }
  NSTextField *label = (NSTextField *)obj;
  NSString *val = SPLStringFromUTF8(text);
  if (![label.stringValue isEqualToString:val]) {
    label.stringValue = val;
  }
}

void SPLTextSetFont(int64_t handle, int32_t fontStyle, double sizePt) {
  id obj = SPLGetHandle(handle);
  if ([obj isKindOfClass:[NSTextField class]]) {
    NSTextField *label = (NSTextField *)obj;
    NSFont *nextFont = SPLResolveFont(fontStyle, sizePt);
    if (![label.font isEqual:nextFont]) {
      label.font = nextFont;
    }
  }
}

void SPLTextSetColor(int64_t handle, int32_t colorRole) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSTextField class]]) {
    return;
  }
  NSTextField *label = (NSTextField *)obj;
  NSColor *nextColor = SPLResolveColor(colorRole);
  if (![label.textColor isEqual:nextColor]) {
    label.textColor = nextColor;
  }
}

void SPLTextSetLines(int64_t handle, int32_t maxLines) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSTextField class]]) {
    return;
  }
  NSTextField *label = (NSTextField *)obj;
  label.maximumNumberOfLines = maxLines;
  if (maxLines == 1) {
    label.usesSingleLineMode = YES;
    label.lineBreakMode = NSLineBreakByTruncatingTail;
  } else {
    label.usesSingleLineMode = NO;
    label.lineBreakMode = NSLineBreakByWordWrapping;
  }
}

int64_t SPLSearchFieldCreate(const char *placeholder, double fontSize, uint64_t changeHandler,
                             uint64_t commandHandler) {
  SaplingSearchTextField *field = [[SaplingSearchTextField alloc] init];
  field.translatesAutoresizingMaskIntoConstraints = NO;
  field.placeholderString = SPLStringFromUTF8(placeholder);
  field.font = [NSFont systemFontOfSize:(fontSize > 0.0 ? (CGFloat)fontSize : 22.0)
                                 weight:NSFontWeightRegular];
  field.bezeled = NO;
  field.bordered = NO;
  field.drawsBackground = NO;
  field.focusRingType = NSFocusRingTypeNone;
  field.editable = YES;
  field.selectable = YES;
  field.usesSingleLineMode = YES;
  field.lineBreakMode = NSLineBreakByTruncatingTail;
  SaplingSearchDelegate *del = [[SaplingSearchDelegate alloc] init];
  del.changeHandler = changeHandler;
  del.commandHandler = commandHandler;
  field.delegate = del;
  SPLSetViewInteractiveSurface(field, YES);
  [field setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
  [field setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow
                                  forOrientation:NSLayoutConstraintOrientationHorizontal];
  objc_setAssociatedObject(field, kSearchDelegateKey, del, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  return SPLPutHandle(field);
}

void SPLSearchFieldSetText(int64_t handle, const char *text) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSTextField class]]) {
    return;
  }
  NSTextField *field = (NSTextField *)obj;
  NSString *val = SPLStringFromUTF8(text);
  if (![field.stringValue isEqualToString:val]) {
    field.stringValue = val;
  }
}

void SPLSearchFieldSetPlaceholder(int64_t handle, const char *placeholder) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSTextField class]]) {
    return;
  }
  NSTextField *field = (NSTextField *)obj;
  NSString *val = SPLStringFromUTF8(placeholder);
  NSString *cur = field.placeholderString != nil ? field.placeholderString : @"";
  if (![cur isEqualToString:val]) {
    field.placeholderString = val;
  }
}

int64_t SPLTextFieldCreate(const char *placeholder, const char *initial, uint64_t changeHandler,
                           uint64_t commitHandler) {
  SaplingTextField *field = [[SaplingTextField alloc] init];
  field.translatesAutoresizingMaskIntoConstraints = NO;
  field.controlSize = NSControlSizeRegular;
  field.font = [NSFont systemFontOfSize:13.0];
  [field setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow
                                  forOrientation:NSLayoutConstraintOrientationHorizontal];
  field.placeholderString = SPLStringFromUTF8(placeholder);
  field.stringValue = SPLStringFromUTF8(initial);
  SaplingFieldDelegate *del = [[SaplingFieldDelegate alloc] init];
  del.changeHandler = changeHandler;
  del.commitHandler = commitHandler;
  field.delegate = del;
  SPLSetViewInteractiveSurface(field, YES);
  objc_setAssociatedObject(field, kFieldDelegateKey, del, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  return SPLPutHandle(field);
}

void SPLTextFieldSetText(int64_t handle, const char *text) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSTextField class]]) {
    return;
  }
  NSTextField *field = (NSTextField *)obj;
  NSString *val = SPLStringFromUTF8(text);
  if (![field.stringValue isEqualToString:val]) {
    field.stringValue = val;
  }
}
