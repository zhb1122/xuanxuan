#import <AppKit/AppKit.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static NSPasteboard *rc_board(const char *name) {
    return name ? [NSPasteboard pasteboardWithName:[NSString stringWithUTF8String:name]]
                : [NSPasteboard generalPasteboard];
}

// No retained Objective-C objects cross FFI; each invocation owns its autorelease pool.
int rc_clipboard_count(const char *name, int64_t *count) {
    @autoreleasepool {
        @try {
            NSPasteboard *board = rc_board(name);
            if (!board) return 1;
            *count = (int64_t)board.changeCount;
            return 0;
        } @catch (NSException *exception) { return 1; }
    }
}

// kind: 0=unsupported/empty, 1=UTF-8 text, 2=PNG. Buffers use malloc/free.
int rc_clipboard_read(const char *name, int64_t *count, int *kind, unsigned char **bytes, size_t *length) {
    *kind = 0; *bytes = NULL; *length = 0;
    @autoreleasepool {
        @try {
            NSPasteboard *board = rc_board(name);
            if (!board) return 1;
            NSInteger before = board.changeCount;
            NSData *data = nil;
            if ([board.types containsObject:NSPasteboardTypePNG]) {
                *kind = 2;
                data = [board dataForType:NSPasteboardTypePNG];
            } else if ([board.types containsObject:NSPasteboardTypeTIFF]) {
                NSData *tiff = [board dataForType:NSPasteboardTypeTIFF];
                if (tiff && tiff.length <= 64 * 1024 * 1024) {
                    NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:tiff];
                    if (rep) {
                        data = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
                        if (data) *kind = 2;
                    }
                }
            } else if ([board.types containsObject:NSPasteboardTypeString]
                       && ![board.types containsObject:NSPasteboardTypeFileURL]) {
                *kind = 1;
                NSString *text = [board stringForType:NSPasteboardTypeString];
                data = [text dataUsingEncoding:NSUTF8StringEncoding];
            }
            if (board.changeCount != before) return 3; // concurrent local copy: retry next poll
            *count = (int64_t)before;
            if (*kind == 0) return 0;
            if (!data) return 1;
            size_t limit = *kind == 1 ? 1024 * 1024 : 8 * 1024 * 1024;
            if (data.length > limit) return 2;
            if (data.length > 0) {
                *bytes = malloc(data.length);
                if (!*bytes) return 1;
                memcpy(*bytes, data.bytes, data.length);
            }
            *length = data.length;
            return 0;
        } @catch (NSException *exception) { return 1; }
    }
}

int rc_clipboard_write(const char *name, int kind, const unsigned char *bytes, size_t length, int64_t *count) {
    @autoreleasepool {
        @try {
            NSPasteboard *board = rc_board(name);
            if (!board) return 1;
            NSPasteboardItem *item = [[NSPasteboardItem alloc] init];
            NSData *data = [NSData dataWithBytes:bytes length:length];
            BOOL valid = NO;
            if (kind == 1) {
                NSString *text = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
                if (text) valid = [item setString:text forType:NSPasteboardTypeString];
            } else if (kind == 2) {
                valid = [item setData:data forType:NSPasteboardTypePNG];
            }
            if (!valid) return 1;
            [board clearContents];
            if (![board writeObjects:@[item]]) return 1;
            *count = (int64_t)board.changeCount;
            return 0;
        } @catch (NSException *exception) { return 1; }
    }
}

void rc_clipboard_free(unsigned char *bytes) { free(bytes); }
void rc_clipboard_release_named(const char *name) {
    @autoreleasepool {
        if (name) [rc_board(name) releaseGlobally];
    }
}
