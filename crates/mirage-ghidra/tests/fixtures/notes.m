// An Objective-C program: classes, properties, lists, literals, blocks and Core Foundation.
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>

@protocol Speaking
- (NSString *)speak;
@end

@interface Note : NSObject <Speaking> {
    int _count;
}
@property(nonatomic, copy) NSString *title;
@property(nonatomic, strong) NSMutableArray<NSString *> *lines;
@property(assign) CGRect frame;
+ (instancetype)noteWithTitle:(NSString *)title;
- (void)addLine:(NSString *)line;
- (BOOL)save:(NSString *)path error:(NSError **)error;
@end

@implementation Note
+ (instancetype)noteWithTitle:(NSString *)title {
    Note *note = [[self alloc] init];
    note.title = title;
    note.lines = [NSMutableArray array];
    return note;
}
- (void)addLine:(NSString *)line {
    if (line.length == 0) return;
    _count++;
    [self.lines addObject:[line uppercaseString]];
}
- (NSString *)speak {
    return [NSString stringWithFormat:@"%@: %d", self.title, _count];
}
- (BOOL)save:(NSString *)path error:(NSError **)error {
    NSString *all = [self.lines componentsJoinedByString:@"\n"];
    return [all writeToFile:path atomically:YES encoding:NSUTF8StringEncoding error:error];
}
@end

__attribute__((noinline)) static NSArray *three(NSString *a, NSNumber *b) {
    return [NSArray arrayWithObjects:a, b, @"three", nil];
}

__attribute__((noinline)) static CFStringRef copyName(CFDictionaryRef from) {
    CFStringRef name = CFDictionaryGetValue(from, CFSTR("name"));
    if (name && CFGetTypeID(name) == CFStringGetTypeID()) return CFRetain(name);
    return NULL;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        Note *note = [Note noteWithTitle:@"Groceries"];
        for (int i = 1; i < argc; i++) [note addLine:@(argv[i])];
        NSError *error = nil;
        if (![note save:@"/nowhere/notes" error:&error]) {
            NSLog(@"failed: %@", error.localizedDescription);
        }
        note.frame = CGRectMake(1, 2, 3, 4);
        NSLog(@"%@ %@", [note speak], three(@"one", @2));
        CFStringRef name = copyName((__bridge CFDictionaryRef) @{@"name" : @"x"});
        if (name) CFRelease(name);
        dispatch_async(dispatch_get_main_queue(), ^{
          NSLog(@"later %@", note.title);
        });
    }
    return 0;
}
