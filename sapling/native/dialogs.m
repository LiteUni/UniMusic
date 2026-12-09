#import "sapling_internal.h"

#include <stdlib.h>
#include <string.h>

#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

static char *DupNSString(NSString *str) {
  const char *utf8 = str != nil ? str.UTF8String : NULL;
  return strdup(utf8 != NULL ? utf8 : "");
}

static NSArray<UTType *> *TypesForExtensionsNl(const char *extensionsNl) {
  NSString *raw = SPLStringFromUTF8(extensionsNl);
  if (raw.length == 0) {
    return @[];
  }
  NSMutableArray<UTType *> *types = [[NSMutableArray alloc] init];
  for (NSString *ext in [raw componentsSeparatedByString:@"\n"]) {
    if (ext.length == 0) {
      continue;
    }
    UTType *ut = [UTType typeWithFilenameExtension:ext];
    if (ut != nil) {
      [types addObject:ut];
    }
  }
  return types;
}

static NSModalResponse RunOpenPanelModal(NSOpenPanel *panel) {
  SPLPanelSetDismissSuppressed(true);
  [NSApp activate];
  NSModalResponse resp = [panel runModal];
  SPLPanelSetDismissSuppressed(false);
  return resp;
}

void SPLFreeString(char *str) { free(str); }

char *SPLDialogOpenFile(const char *title, const char *extensionsNl) {
  NSOpenPanel *panel = [NSOpenPanel openPanel];
  NSString *titleStr = SPLStringFromUTF8(title);
  if (titleStr.length > 0) {
    panel.title = titleStr;
  }
  panel.canChooseFiles = YES;
  panel.canChooseDirectories = NO;
  panel.allowsMultipleSelection = NO;
  NSArray<UTType *> *types = TypesForExtensionsNl(extensionsNl);
  if (types.count > 0) {
    panel.allowedContentTypes = types;
  }
  if (RunOpenPanelModal(panel) == NSModalResponseOK && panel.URL.path != nil) {
    return DupNSString(panel.URL.path);
  }
  return NULL;
}

char *SPLDialogPickDirectory(const char *title, bool canCreateDirectories) {
  NSOpenPanel *panel = [NSOpenPanel openPanel];
  NSString *titleStr = SPLStringFromUTF8(title);
  if (titleStr.length > 0) {
    panel.title = titleStr;
  }
  panel.canChooseFiles = NO;
  panel.canChooseDirectories = YES;
  panel.canCreateDirectories = canCreateDirectories ? YES : NO;
  panel.allowsMultipleSelection = NO;
  if (RunOpenPanelModal(panel) == NSModalResponseOK && panel.URL.path != nil) {
    return DupNSString(panel.URL.path);
  }
  return NULL;
}

char *SPLDialogPickFiles(const char *title, const char *extensionsNl) {
  NSOpenPanel *panel = [NSOpenPanel openPanel];
  NSString *titleStr = SPLStringFromUTF8(title);
  if (titleStr.length > 0) {
    panel.title = titleStr;
  }
  panel.canChooseFiles = YES;
  panel.canChooseDirectories = NO;
  panel.allowsMultipleSelection = YES;
  NSArray<UTType *> *types = TypesForExtensionsNl(extensionsNl);
  if (types.count > 0) {
    panel.allowedContentTypes = types;
  }
  if (RunOpenPanelModal(panel) == NSModalResponseOK && panel.URLs.count > 0) {
    NSMutableArray<NSString *> *paths = [[NSMutableArray alloc] init];
    for (NSURL *url in panel.URLs) {
      if (url.path.length > 0) {
        [paths addObject:url.path];
      }
    }
    return DupNSString([paths componentsJoinedByString:@"\n"]);
  }
  return DupNSString(@"");
}

bool SPLDialogRevealInFinder(const char *path) {
  NSString *raw = SPLStringFromUTF8(path);
  if (raw.length == 0) {
    return false;
  }
  NSString *cur = raw.stringByStandardizingPath;
  NSFileManager *fm = [NSFileManager defaultManager];
  BOOL isDir = NO;
  if ([fm fileExistsAtPath:cur isDirectory:&isDir]) {
    if (isDir) {
      [[NSWorkspace sharedWorkspace] openURL:[NSURL fileURLWithPath:cur]];
    } else {
      [[NSWorkspace sharedWorkspace]
          activateFileViewerSelectingURLs:@[ [NSURL fileURLWithPath:cur] ]];
    }
    return true;
  }

  // Reveal the nearest existing parent directory instead of creating missing paths
  NSString *parent = [cur stringByDeletingLastPathComponent];
  while (parent.length > 0 && ![parent isEqualToString:cur]) {
    if ([fm fileExistsAtPath:parent isDirectory:&isDir]) {
      [[NSWorkspace sharedWorkspace] openURL:[NSURL fileURLWithPath:parent]];
      return true;
    }
    cur = parent;
    parent = [cur stringByDeletingLastPathComponent];
  }
  return false;
}

static NSAlert *MakeAlert(const char *title, const char *message) {
  NSAlert *alert = [[NSAlert alloc] init];
  if (NSApp.applicationIconImage != nil) {
    alert.icon = NSApp.applicationIconImage;
  }
  alert.messageText = SPLStringFromUTF8(title);
  alert.informativeText = SPLStringFromUTF8(message);
  return alert;
}

char *SPLDialogPromptText(const char *title, const char *message, const char *placeholder,
                          const char *initial, const char *confirmLabel, const char *cancelLabel) {
  SPLPanelSetDismissSuppressed(true);
  NSAlert *alert = MakeAlert(title, message);
  NSString *okTitle = SPLStringFromUTF8(confirmLabel);
  NSString *cancelTitle = SPLStringFromUTF8(cancelLabel);
  NSString *defaultOk = NSLocalizedString(@"OK", nil);
  NSString *defaultCancel = NSLocalizedString(@"Cancel", nil);
  [alert addButtonWithTitle:(okTitle.length > 0 ? okTitle : defaultOk)];
  [alert addButtonWithTitle:(cancelTitle.length > 0 ? cancelTitle : defaultCancel)];

  NSTextField *input = [NSTextField textFieldWithString:SPLStringFromUTF8(initial)];
  input.frame = NSMakeRect(0.0, 0.0, 420.0, 64.0);
  input.usesSingleLineMode = NO;
  input.lineBreakMode = NSLineBreakByCharWrapping;
  input.cell.wraps = YES;
  input.cell.scrollable = NO;
  input.placeholderString = SPLStringFromUTF8(placeholder);
  alert.accessoryView = input;
  alert.window.initialFirstResponder = input;

  [NSApp activate];
  NSModalResponse resp = [alert runModal];
  SPLPanelSetDismissSuppressed(false);
  if (resp == NSAlertFirstButtonReturn) {
    return DupNSString(input.stringValue);
  }
  return NULL;
}

void SPLDialogShowAlert(const char *title, const char *message, const char *buttonLabel) {
  SPLPanelSetDismissSuppressed(true);
  NSAlert *alert = MakeAlert(title, message);
  NSString *okTitle = SPLStringFromUTF8(buttonLabel);
  NSString *defaultOk = NSLocalizedString(@"OK", nil);
  [alert addButtonWithTitle:(okTitle.length > 0 ? okTitle : defaultOk)];
  [NSApp activate];
  [alert runModal];
  SPLPanelSetDismissSuppressed(false);
}
